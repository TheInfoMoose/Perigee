//! Windows Media Foundation HW/SW MFT video encoder (`AV1` primary, `H264` baseline).
//!
//! Pure-Rust candidate selection and cross-platform types compile on all OSes; Win32 COM MTA
//! and `IMFTransform` FFI calls are gated under `#[cfg(target_os = "windows")]` and run on a
//! dedicated internal worker thread so [`MediaFoundationVideoEncoder`] is cleanly `Send + Sync`.

use anyhow::{Result, bail};

use perigee_protocol::{VideoCodec, VideoFrameMessage};

use crate::CapturedFrame;
use crate::encoder::{EncoderConfig, VideoEncoder};

/// Execution backend selected for a Windows Media Foundation video encoder MFT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfBackendKind {
    /// Hardware-accelerated Media Foundation Transform (`MFT_ENUM_FLAG_HARDWARE`).
    Hardware,
    /// Software Media Foundation Transform (`MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT`).
    Software,
}

/// Media Foundation async MFT event indicating the transform is ready for another input sample
/// (`METransformNeedInput`).
pub const ME_TRANSFORM_NEED_INPUT: u32 = 601;

/// Media Foundation async MFT event indicating an output sample is ready to be pulled
/// (`METransformHaveOutput`).
pub const ME_TRANSFORM_HAVE_OUTPUT: u32 = 602;

/// Media Foundation async MFT event indicating a requested drain has completed
/// (`METransformDrainComplete`).
pub const ME_TRANSFORM_DRAIN_COMPLETE: u32 = 603;

/// Media Foundation async MFT informational marker event (`METransformMarker`).
pub const ME_TRANSFORM_MARKER: u32 = 604;

/// Raw `HRESULT` value for `MF_E_NO_EVENTS_AVAILABLE` (`0xC00D3E80`).
pub const MF_E_NO_EVENTS_AVAILABLE_RAW: i32 = 0xC00D_3E80_u32 as i32;

/// Maximum number of `IMFMediaEventGenerator::GetEvent` polls per encode step before failing.
pub const MAX_MF_ASYNC_EVENT_POLLS: usize = 64;

/// Tracks queued `IMFMediaEventGenerator` tokens for an asynchronous Media Foundation encoder MFT.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MfAsyncEventState {
    pub pending_need_input: usize,
    pub pending_have_output: usize,
    pub drain_complete: bool,
}

impl MfAsyncEventState {
    /// Records an event type returned by `IMFMediaEvent::GetType`.
    pub fn record_event(&mut self, event_type: u32) {
        match event_type {
            ME_TRANSFORM_NEED_INPUT => {
                self.pending_need_input = self.pending_need_input.saturating_add(1);
            }
            ME_TRANSFORM_HAVE_OUTPUT => {
                self.pending_have_output = self.pending_have_output.saturating_add(1);
            }
            ME_TRANSFORM_DRAIN_COMPLETE => {
                self.drain_complete = true;
            }
            _ => {
                // Ignore ME_TRANSFORM_MARKER and other informational events.
            }
        }
    }

    /// Consumes one pending `METransformNeedInput` token if available.
    pub fn consume_need_input(&mut self) -> bool {
        if self.pending_need_input > 0 {
            self.pending_need_input -= 1;
            true
        } else {
            false
        }
    }

    /// Consumes one pending `METransformHaveOutput` token if available.
    pub fn consume_have_output(&mut self) -> bool {
        if self.pending_have_output > 0 {
            self.pending_have_output -= 1;
            true
        } else {
            false
        }
    }
}

/// Outcome of submitting a single NV12 frame to an active Media Foundation encoder MFT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MfEncodeStepOutcome {
    Produced { payload: Vec<u8>, is_keyframe: bool },
    NeedMoreInput,
}

/// Worker-level disposition after an MFT encode error or buffering signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfWorkerDisposition {
    KeepActive,
    FallbackToSoftware,
    ResetActive,
}

/// Classifies how the Media Foundation encoder worker should handle an error or buffering signal.
pub fn classify_mf_encode_error(
    allow_hardware: bool,
    active_is_hardware: bool,
    is_need_more_input: bool,
) -> MfWorkerDisposition {
    if is_need_more_input {
        MfWorkerDisposition::KeepActive
    } else if allow_hardware && active_is_hardware {
        MfWorkerDisposition::FallbackToSoftware
    } else {
        MfWorkerDisposition::ResetActive
    }
}

/// Resolves the `MFSampleExtension_CleanPoint` attribute into a boolean keyframe flag without
/// fabricating keyframes when the attribute is absent or zero.
pub fn resolve_mf_clean_point(clean_point_attr: Option<u32>) -> bool {
    matches!(clean_point_attr, Some(v) if v != 0)
}

/// H.264 Baseline profile identifier (`eAVEncH264VProfile_Base` = 66).
pub const H264_BASELINE_PROFILE_ID: u32 = 66;

/// Default B-picture count forced on Media Foundation H.264 encoders for zero-reorder low latency.
pub const H264_ZERO_B_PICTURE_COUNT: u32 = 0;

/// Returns `Some(H264_BASELINE_PROFILE_ID)` for `VideoCodec::H264` and `None` for other codecs.
pub fn mf_h264_zero_reorder_profile(codec: VideoCodec) -> Option<u32> {
    match codec {
        VideoCodec::H264 => Some(H264_BASELINE_PROFILE_ID),
        VideoCodec::AV1 | VideoCodec::RawBgra => None,
    }
}

const H264_NAL_TYPE_IDR: u8 = 5;
const H264_NAL_TYPE_SPS: u8 = 7;
const H264_NAL_TYPE_PPS: u8 = 8;
const H264_NAL_TYPE_AUD: u8 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AnnexBNalUnit {
    start: usize,
    end: usize,
    nal_type: u8,
}

fn parse_annex_b_nal_units(payload: &[u8]) -> Vec<AnnexBNalUnit> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i < payload.len() {
        if i + 4 <= payload.len() && payload[i..i + 4] == [0, 0, 0, 1] {
            starts.push((i, 4usize));
            i += 4;
        } else if i + 3 <= payload.len() && payload[i..i + 3] == [0, 0, 1] {
            starts.push((i, 3usize));
            i += 3;
        } else {
            i += 1;
        }
    }

    let mut nals = Vec::with_capacity(starts.len());
    for (idx, &(start, sc_len)) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).map_or(payload.len(), |&(next, _)| next);
        let header_pos = start + sc_len;
        if header_pos < end {
            nals.push(AnnexBNalUnit {
                start,
                end,
                nal_type: payload[header_pos] & 0x1F,
            });
        }
    }
    nals
}

/// Caches Annex-B H.264 SPS (NAL type 7) and PPS (NAL type 8) parameter sets extracted from
/// encoded access units and prepends missing parameter sets onto mid-stream keyframe / IDR
/// access units so decoders always receive self-contained IDR recovery frames.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct H264AnnexBParamSetCache {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl H264AnnexBParamSetCache {
    /// Creates an empty parameter-set cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears any cached SPS and PPS parameter sets.
    pub fn clear(&mut self) {
        self.sps = None;
        self.pps = None;
    }

    /// Returns whether an SPS (NAL type 7) parameter set is currently cached.
    pub fn has_sps(&self) -> bool {
        self.sps.is_some()
    }

    /// Returns whether a PPS (NAL type 8) parameter set is currently cached.
    pub fn has_pps(&self) -> bool {
        self.pps.is_some()
    }

    /// Scans an Annex-B H.264 access unit, updates cached SPS/PPS parameter sets when present,
    /// and prepends any missing cached SPS/PPS onto keyframe or IDR access units.
    pub fn process_access_unit(&mut self, payload: Vec<u8>, is_keyframe: bool) -> Vec<u8> {
        if payload.is_empty() {
            return payload;
        }

        let nals = parse_annex_b_nal_units(&payload);
        if nals.is_empty() {
            return payload;
        }

        let mut sps_bytes = Vec::new();
        let mut pps_bytes = Vec::new();
        let mut has_sps_in_au = false;
        let mut has_pps_in_au = false;
        let mut contains_idr = false;
        let mut last_sps_end: Option<usize> = None;

        for nal in &nals {
            match nal.nal_type {
                H264_NAL_TYPE_SPS => {
                    has_sps_in_au = true;
                    sps_bytes.extend_from_slice(&payload[nal.start..nal.end]);
                    last_sps_end = Some(nal.end);
                }
                H264_NAL_TYPE_PPS => {
                    has_pps_in_au = true;
                    pps_bytes.extend_from_slice(&payload[nal.start..nal.end]);
                }
                H264_NAL_TYPE_IDR => {
                    contains_idr = true;
                }
                _ => {}
            }
        }

        if has_sps_in_au {
            self.sps = Some(sps_bytes);
        }
        if has_pps_in_au {
            self.pps = Some(pps_bytes);
        }

        if !is_keyframe && !contains_idr {
            return payload;
        }

        if has_sps_in_au && has_pps_in_au {
            return payload;
        }

        let mut aud_insert_offset = 0;
        for nal in &nals {
            if nal.nal_type == H264_NAL_TYPE_AUD && nal.start == aud_insert_offset {
                aud_insert_offset = nal.end;
            } else {
                break;
            }
        }

        match (has_sps_in_au, has_pps_in_au) {
            (false, false) => {
                let cached_sps = self.sps.as_deref();
                let cached_pps = self.pps.as_deref();
                if cached_sps.is_none() && cached_pps.is_none() {
                    return payload;
                }
                let extra = cached_sps.map_or(0, <[u8]>::len) + cached_pps.map_or(0, <[u8]>::len);
                let mut out = Vec::with_capacity(payload.len() + extra);
                out.extend_from_slice(&payload[..aud_insert_offset]);
                if let Some(sps) = cached_sps {
                    out.extend_from_slice(sps);
                }
                if let Some(pps) = cached_pps {
                    out.extend_from_slice(pps);
                }
                out.extend_from_slice(&payload[aud_insert_offset..]);
                out
            }
            (false, true) => {
                let Some(sps) = self.sps.as_deref() else {
                    return payload;
                };
                let mut out = Vec::with_capacity(payload.len() + sps.len());
                out.extend_from_slice(&payload[..aud_insert_offset]);
                out.extend_from_slice(sps);
                out.extend_from_slice(&payload[aud_insert_offset..]);
                out
            }
            (true, false) => {
                let Some(pps) = self.pps.as_deref() else {
                    return payload;
                };
                let insert_offset = last_sps_end.unwrap_or(aud_insert_offset);
                let mut out = Vec::with_capacity(payload.len() + pps.len());
                out.extend_from_slice(&payload[..insert_offset]);
                out.extend_from_slice(pps);
                out.extend_from_slice(&payload[insert_offset..]);
                out
            }
            (true, true) => payload,
        }
    }
}

/// Maximum tracked pipeline depth for Media Foundation encoder keyframe lookahead.
pub const MAX_MF_KEYFRAME_PIPELINE_DEPTH: u32 = 8;

/// Action the Media Foundation encoder worker should take on a produced sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfEncodeOutcomeAction {
    /// Emit the produced sample as-is (either a real CleanPoint keyframe, a normal delta frame,
    /// an earlier buffered pre-keyframe P-frame still within the pipeline window, or a frame
    /// accepted after the one-shot reopen guard was already spent).
    EmitFrame {
        is_keyframe: bool,
        keep_pending_keyframe: bool,
    },
    /// The MFT failed to emit a CleanPoint after the buffered pipeline window drained and has
    /// not yet been reopened once since the last CleanPoint; reopen the MFT once and retry.
    ReopenOnce,
}

/// Tracks Media Foundation encoder MFT pipeline depth and keyframe-wait window so pipelined
/// MFTs can emit earlier buffered pre-keyframe delta frames without tearing down the MFT,
/// while preventing livelock if an MFT never emits `MFSampleExtension_CleanPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MfKeyframePipelineState {
    buffered_in_flight: u32,
    awaiting_keyframe_window: Option<u32>,
    reopened_without_clean_point: bool,
}

impl MfKeyframePipelineState {
    /// Creates a fresh pipeline state for a newly opened MFT.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets pipeline depth and keyframe-wait window after opening or reopening an MFT.
    ///
    /// Pass `preserve_reopen_guard = false` on initial open, resolution change, or HW→SW
    /// fallback; pass `preserve_reopen_guard = true` on a one-shot `ReopenOnce` reopen.
    pub fn on_mft_opened(&mut self, preserve_reopen_guard: bool) {
        self.buffered_in_flight = 0;
        self.awaiting_keyframe_window = None;
        if !preserve_reopen_guard {
            self.reopened_without_clean_point = false;
        }
    }

    /// Records a `NeedMoreInput` step (1 input submitted, 0 outputs pulled: +1 pipeline depth).
    pub fn on_need_more_input(&mut self, requested_keyframe: bool) {
        self.buffered_in_flight = self
            .buffered_in_flight
            .saturating_add(1)
            .min(MAX_MF_KEYFRAME_PIPELINE_DEPTH);
        if requested_keyframe && self.awaiting_keyframe_window.is_none() {
            self.awaiting_keyframe_window = Some(self.buffered_in_flight.saturating_sub(1));
        }
    }

    /// Evaluates a `Produced` sample against the current pipeline depth and keyframe-wait window.
    ///
    /// `buffered_in_flight` is intentionally preserved on `Produced` because `encode_nv12`
    /// submits 1 input and pulls at most 1 output per call (+1 in / -1 out = 0 net depth change).
    pub fn on_produced(
        &mut self,
        requested_keyframe: bool,
        is_keyframe: bool,
    ) -> MfEncodeOutcomeAction {
        if is_keyframe {
            self.awaiting_keyframe_window = None;
            self.reopened_without_clean_point = false;
            return MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            };
        }

        if requested_keyframe && self.awaiting_keyframe_window.is_none() {
            if self.buffered_in_flight > 0 {
                self.awaiting_keyframe_window = Some(self.buffered_in_flight - 1);
                MfEncodeOutcomeAction::EmitFrame {
                    is_keyframe: false,
                    keep_pending_keyframe: true,
                }
            } else if !self.reopened_without_clean_point {
                self.reopened_without_clean_point = true;
                MfEncodeOutcomeAction::ReopenOnce
            } else {
                MfEncodeOutcomeAction::EmitFrame {
                    is_keyframe: false,
                    keep_pending_keyframe: false,
                }
            }
        } else if let Some(remaining) = self.awaiting_keyframe_window {
            if remaining > 0 {
                self.awaiting_keyframe_window = Some(remaining - 1);
                MfEncodeOutcomeAction::EmitFrame {
                    is_keyframe: false,
                    keep_pending_keyframe: true,
                }
            } else {
                self.awaiting_keyframe_window = None;
                if !self.reopened_without_clean_point {
                    self.reopened_without_clean_point = true;
                    MfEncodeOutcomeAction::ReopenOnce
                } else {
                    MfEncodeOutcomeAction::EmitFrame {
                        is_keyframe: false,
                        keep_pending_keyframe: false,
                    }
                }
            }
        } else {
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: false,
            }
        }
    }

    /// Returns whether the caller should assert `CODECAPI_AVEncVideoForceKeyFrame` on the
    /// current input frame.
    ///
    /// Returns `true` only when a keyframe is needed and no keyframe-wait window is currently
    /// draining, preventing pipelined MFTs from asserting `force_keyframe` repeatedly on
    /// intermediate frames while waiting for an already-requested keyframe to emerge.
    pub fn should_force_keyframe_on_input(&self, need_keyframe: bool) -> bool {
        need_keyframe && self.awaiting_keyframe_window.is_none()
    }

    /// Returns the tracked number of input frames currently buffered inside the active MFT.
    pub fn buffered_in_flight(&self) -> u32 {
        self.buffered_in_flight
    }

    /// Returns the remaining pre-keyframe outputs expected before a requested keyframe emerges.
    pub fn awaiting_keyframe_window(&self) -> Option<u32> {
        self.awaiting_keyframe_window
    }

    /// Returns whether the one-shot reopen guard has already been spent without seeing a CleanPoint.
    pub fn reopened_without_clean_point(&self) -> bool {
        self.reopened_without_clean_point
    }
}

/// Candidate Media Foundation video encoder discovered via `MFTEnumEx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MfEncoderCandidate {
    /// Friendly display name reported by `MFT_FRIENDLY_NAME_Attribute`.
    pub name: String,
    /// Video codec encoded by this candidate (`AV1` or `H264`).
    pub codec: VideoCodec,
    /// Whether this candidate is hardware-backed or software-backed.
    pub backend: MfBackendKind,
}

/// Selects the best matching [`MfEncoderCandidate`] for `codec`.
///
/// When `prefer_hardware` is `true`, [`MfBackendKind::Hardware`] candidates are preferred ahead of
/// [`MfBackendKind::Software`]. When `prefer_hardware` is `false`, software candidates are
/// preferred first with hardware fallback. Returns `None` if no candidate matches `codec`.
pub fn select_mf_encoder_candidate(
    candidates: &[MfEncoderCandidate],
    codec: VideoCodec,
    prefer_hardware: bool,
) -> Option<&MfEncoderCandidate> {
    let preferred = if prefer_hardware {
        MfBackendKind::Hardware
    } else {
        MfBackendKind::Software
    };
    let fallback = if prefer_hardware {
        MfBackendKind::Software
    } else {
        MfBackendKind::Hardware
    };

    candidates
        .iter()
        .find(|candidate| candidate.codec == codec && candidate.backend == preferred)
        .or_else(|| {
            candidates
                .iter()
                .find(|candidate| candidate.codec == codec && candidate.backend == fallback)
        })
}

/// Probes available Windows Media Foundation video encoder codecs in priority order
/// (`[VideoCodec::AV1, VideoCodec::H264]`).
///
/// On non-Windows platforms this always returns an empty vector.
pub fn available_mf_encoder_codecs() -> Vec<VideoCodec> {
    #[cfg(target_os = "windows")]
    {
        win_mf::available_codecs()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Windows Media Foundation (`IMFTransform`) video encoder supporting `VideoCodec::AV1` and
/// `VideoCodec::H264`.
///
/// On Windows, all COM MTA (`CoInitializeEx(COINIT_MULTITHREADED)`) and `IMFTransform` state is
/// confined to a dedicated worker thread, guaranteeing `Send + Sync` safety under
/// `tokio::task::spawn_blocking` and deterministic teardown (`IMFTransform` drop -> `MFShutdown`
/// -> `CoUninitialize`) on [`Drop`].
pub struct MediaFoundationVideoEncoder {
    config: EncoderConfig,
    backend: MfBackendKind,
    #[cfg(target_os = "windows")]
    worker: std::sync::Mutex<Option<win_mf::MfWorkerHandle>>,
}

impl MediaFoundationVideoEncoder {
    /// Creates a new Windows Media Foundation encoder for `VideoCodec::AV1` or `VideoCodec::H264`.
    pub fn new(config: EncoderConfig) -> Result<Self> {
        if !matches!(config.codec, VideoCodec::AV1 | VideoCodec::H264) {
            bail!(
                "MediaFoundationVideoEncoder only supports AV1 and H264, got {:?}",
                config.codec
            );
        }
        if config.target_fps == 0 {
            bail!("target_fps must be non-zero");
        }
        if config.target_bitrate_kbps == 0 {
            bail!("target_bitrate_kbps must be non-zero");
        }

        #[cfg(target_os = "windows")]
        {
            let (worker, backend) = win_mf::MfWorkerHandle::spawn(config.clone())?;
            Ok(Self {
                config,
                backend,
                worker: std::sync::Mutex::new(Some(worker)),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            bail!("Windows Media Foundation video encoder is only available on Windows")
        }
    }

    /// Returns whether this encoder instance is backed by a hardware or software MFT.
    pub fn backend_kind(&self) -> MfBackendKind {
        self.backend
    }

    /// Returns the video codec configured for this encoder.
    pub fn codec(&self) -> VideoCodec {
        self.config.codec
    }

    /// Returns a reference to the current encoder configuration.
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }
}

impl VideoEncoder for MediaFoundationVideoEncoder {
    fn encode(&mut self, frame: &CapturedFrame, force_keyframe: bool) -> Result<VideoFrameMessage> {
        match self.encode_optional(frame, force_keyframe)? {
            Some(msg) => Ok(msg),
            None => bail!(
                "Media Foundation encoder MFT returned MF_E_TRANSFORM_NEED_MORE_INPUT while buffering input frames"
            ),
        }
    }

    fn encode_optional(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<Option<VideoFrameMessage>> {
        #[cfg(target_os = "windows")]
        {
            let guard = self
                .worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Media Foundation worker mutex poisoned"))?;
            let worker = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Media Foundation encoder worker has stopped"))?;
            let (msg, active_backend) = worker.encode_optional(frame.clone(), force_keyframe)?;
            self.backend = active_backend;
            Ok(msg)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (frame, force_keyframe);
            bail!("Windows Media Foundation video encoder is only available on Windows")
        }
    }

    fn update_bitrate(&mut self, target_bitrate_kbps: u32) -> Result<()> {
        if target_bitrate_kbps == 0 {
            bail!("target_bitrate_kbps must be non-zero");
        }
        self.config.target_bitrate_kbps = target_bitrate_kbps;
        #[cfg(target_os = "windows")]
        {
            let guard = self
                .worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Media Foundation worker mutex poisoned"))?;
            let worker = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Media Foundation encoder worker has stopped"))?;
            worker.update_bitrate(target_bitrate_kbps)?;
        }
        Ok(())
    }

    fn update_framerate(&mut self, target_fps: u32) -> Result<()> {
        if target_fps == 0 {
            bail!("target_fps must be non-zero");
        }
        self.config.target_fps = target_fps;
        #[cfg(target_os = "windows")]
        {
            let guard = self
                .worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Media Foundation worker mutex poisoned"))?;
            let worker = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Media Foundation encoder worker has stopped"))?;
            worker.update_framerate(target_fps)?;
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl Drop for MediaFoundationVideoEncoder {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(worker) = guard.take()
        {
            worker.shutdown();
        }
    }
}

#[cfg(target_os = "windows")]
mod win_mf {
    use std::collections::VecDeque;
    use std::mem::ManuallyDrop;
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use anyhow::{Context, Result, anyhow, bail};
    use tracing::{debug, info, warn};
    use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncVideoForceKeyFrame,
        CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFSample,
        IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
        MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
        MFSTARTUP_NOSOCKET, MFSampleExtension_CleanPoint, MFShutdown, MFStartup,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
        MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1,
        MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
        eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{GUID, Interface};

    use perigee_protocol::{PixelFormat, VideoCodec, VideoFrameMessage};

    use super::{
        H264_ZERO_B_PICTURE_COUNT, H264AnnexBParamSetCache, MAX_MF_ASYNC_EVENT_POLLS,
        MF_E_NO_EVENTS_AVAILABLE_RAW, MfAsyncEventState, MfBackendKind, MfEncodeOutcomeAction,
        MfEncodeStepOutcome, MfEncoderCandidate, MfKeyframePipelineState, MfWorkerDisposition,
        classify_mf_encode_error, mf_h264_zero_reorder_profile, resolve_mf_clean_point,
    };
    use crate::CapturedFrame;
    use crate::encoder::{EncoderConfig, bgra_or_rgba_to_nv12};

    struct ComMfGuard {
        com_initialized: bool,
    }

    impl ComMfGuard {
        fn init() -> Result<Self> {
            // SAFETY: `CoInitializeEx(None, COINIT_MULTITHREADED)` initializes COM MTA on the
            // calling thread; the reserved pointer is `None` as required by Win32.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let com_initialized = if hr == S_OK || hr == S_FALSE {
                true
            } else if hr == RPC_E_CHANGED_MODE {
                false
            } else {
                hr.ok()
                    .context("CoInitializeEx(COINIT_MULTITHREADED) failed")?;
                false
            };

            // SAFETY: COM is initialized on this thread; `MFStartup` pairs with `MFShutdown` on drop.
            if let Err(err) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
                if com_initialized {
                    // SAFETY: Balanced with the successful `CoInitializeEx` call above.
                    unsafe { CoUninitialize() };
                }
                return Err(anyhow!("MFStartup failed: {err}"));
            }

            Ok(Self { com_initialized })
        }
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            // SAFETY: Paired with `MFStartup` in `ComMfGuard::init`; all MFT COM objects are
            // dropped before this guard exits scope.
            if let Err(err) = unsafe { MFShutdown() } {
                warn!(error = %err, "MFShutdown returned error during encoder teardown");
            }
            if self.com_initialized {
                // SAFETY: Paired with `CoInitializeEx` on this same worker thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct EnumeratedActivate {
        candidate: MfEncoderCandidate,
        activate: IMFActivate,
    }

    fn codec_subtype_guid(codec: VideoCodec) -> Result<GUID> {
        match codec {
            VideoCodec::AV1 => Ok(MFVideoFormat_AV1),
            VideoCodec::H264 => Ok(MFVideoFormat_H264),
            other => bail!("unsupported Media Foundation video codec: {other:?}"),
        }
    }

    fn read_friendly_name(activate: &IMFActivate) -> String {
        // SAFETY: `activate` is a valid COM `IMFActivate` pointer; `GetStringLength` queries the
        // UTF-16 character count for `MFT_FRIENDLY_NAME_Attribute`.
        let Ok(len) = (unsafe { activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }) else {
            return "MediaFoundation MFT".to_string();
        };
        let mut buf = vec![0u16; (len as usize).saturating_add(1)];
        // SAFETY: `buf` is allocated with `len + 1` UTF-16 code units for the NUL-terminated string.
        if unsafe { activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) }.is_err() {
            return "MediaFoundation MFT".to_string();
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..nul])
    }

    fn enumerate_mfts(
        codec: VideoCodec,
        backend: MfBackendKind,
    ) -> Result<Vec<EnumeratedActivate>> {
        let subtype = codec_subtype_guid(codec)?;
        let output_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let flags = match backend {
            MfBackendKind::Hardware => MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            MfBackendKind::Software => {
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
            }
        };

        let mut pp_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;

        // SAFETY: `MFTEnumEx` writes a COM-allocated array of `count` `IMFActivate` interface
        // pointers into `pp_activates`, which we take ownership of and free via `CoTaskMemFree`.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&output_type),
                &mut pp_activates,
                &mut count,
            )
        }
        .with_context(|| format!("MFTEnumEx failed for {codec:?} ({backend:?})"))?;

        let mut results = Vec::with_capacity(count as usize);
        if !pp_activates.is_null() {
            for idx in 0..(count as usize) {
                // SAFETY: `pp_activates` points to `count` initialized `Option<IMFActivate>` slots
                // allocated by `MFTEnumEx`; each slot is read once to transfer COM refcount ownership.
                let slot = unsafe { std::ptr::read(pp_activates.add(idx)) };
                if let Some(activate) = slot {
                    let name = read_friendly_name(&activate);
                    results.push(EnumeratedActivate {
                        candidate: MfEncoderCandidate {
                            name,
                            codec,
                            backend,
                        },
                        activate,
                    });
                }
            }
            // SAFETY: `pp_activates` was allocated by `MFTEnumEx` using the COM task allocator.
            unsafe { CoTaskMemFree(Some(pp_activates.cast())) };
        }

        Ok(results)
    }

    pub fn available_codecs() -> Vec<VideoCodec> {
        let Ok(_guard) = ComMfGuard::init() else {
            return Vec::new();
        };
        let mut codecs = Vec::new();
        for codec in [VideoCodec::AV1, VideoCodec::H264] {
            let has_hw = enumerate_mfts(codec, MfBackendKind::Hardware)
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            let has_sw = !has_hw
                && enumerate_mfts(codec, MfBackendKind::Software)
                    .map(|v| !v.is_empty())
                    .unwrap_or(false);
            if has_hw || has_sw {
                codecs.push(codec);
            }
        }
        codecs
    }

    #[inline]
    fn pack_u64(high: u32, low: u32) -> u64 {
        ((high as u64) << 32) | (low as u64)
    }

    struct ActivateShutdownGuard {
        activate: IMFActivate,
        armed: bool,
    }

    impl Drop for ActivateShutdownGuard {
        fn drop(&mut self) {
            if self.armed {
                // SAFETY: `self.activate` successfully activated an MFT via `ActivateObject` and
                // all COM interfaces (`codec_api`, `event_gen`, `transform`) have already been
                // released before this guard drops.
                unsafe {
                    let _ = self.activate.ShutdownObject();
                }
            }
        }
    }

    enum PullOutputResult {
        Produced { payload: Vec<u8>, is_keyframe: bool },
        StreamChange,
        NeedMoreInput,
    }

    struct ActiveMft {
        codec_api: Option<ICodecAPI>,
        event_gen: Option<IMFMediaEventGenerator>,
        transform: IMFTransform,
        // Must remain the LAST COM field so `codec_api`, `event_gen`, and `transform` drop
        // strictly before `ActivateShutdownGuard::drop` calls `IMFActivate::ShutdownObject()`.
        _activate_guard: ActivateShutdownGuard,
        is_async: bool,
        event_state: MfAsyncEventState,
        pending_outputs: VecDeque<(Vec<u8>, bool)>,
        codec: VideoCodec,
        h264_param_sets: H264AnnexBParamSetCache,
        backend: MfBackendKind,
        name: String,
        input_stream_id: u32,
        output_stream_id: u32,
        width: u32,
        height: u32,
        pts_hns: i64,
    }

    impl ActiveMft {
        fn open(
            config: &EncoderConfig,
            width: u32,
            height: u32,
            allow_hardware: bool,
        ) -> Result<Self> {
            let order = if allow_hardware && config.enable_hardware_accel {
                [MfBackendKind::Hardware, MfBackendKind::Software]
            } else {
                [MfBackendKind::Software, MfBackendKind::Hardware]
            };

            let mut last_err = anyhow!(
                "no Media Foundation encoder MFT available for {:?}",
                config.codec
            );

            for backend in order {
                if backend == MfBackendKind::Hardware && !allow_hardware {
                    continue;
                }
                let activates = match enumerate_mfts(config.codec, backend) {
                    Ok(list) => list,
                    Err(err) => {
                        last_err = err;
                        continue;
                    }
                };
                for item in activates {
                    match Self::activate_and_configure(item, config, width, height) {
                        Ok(active) => {
                            info!(
                                codec = ?config.codec,
                                backend = ?active.backend,
                                mft = %active.name,
                                is_async = active.is_async,
                                width,
                                height,
                                "Activated Windows Media Foundation encoder MFT"
                            );
                            return Ok(active);
                        }
                        Err(err) => {
                            debug!(
                                codec = ?config.codec,
                                backend = ?backend,
                                error = %err,
                                "Skipping Media Foundation encoder MFT candidate"
                            );
                            last_err = err;
                        }
                    }
                }
            }

            Err(last_err)
        }

        fn activate_and_configure(
            item: EnumeratedActivate,
            config: &EncoderConfig,
            width: u32,
            height: u32,
        ) -> Result<Self> {
            let mut activate_guard = ActivateShutdownGuard {
                activate: item.activate,
                armed: false,
            };

            // SAFETY: `activate_guard.activate` is a valid `IMFActivate` from `MFTEnumEx`.
            let transform: IMFTransform = unsafe { activate_guard.activate.ActivateObject() }
                .with_context(|| format!("ActivateObject failed for {}", item.candidate.name))?;
            activate_guard.armed = true;

            // Detect asynchronous MFTs and require unlock + IMFMediaEventGenerator.
            // SAFETY: `transform` is a valid activated `IMFTransform`.
            let is_async = match unsafe { transform.GetAttributes() } {
                Ok(attrs) => {
                    // SAFETY: `attrs` is a valid `IMFAttributes` interface on `transform`.
                    let async_flag = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0);
                    if async_flag != 0 {
                        // SAFETY: Unlocking an async MFT per Media Foundation contract.
                        unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }.with_context(
                            || {
                                format!(
                                    "MF_TRANSFORM_ASYNC_UNLOCK failed for {}",
                                    item.candidate.name
                                )
                            },
                        )?;
                        true
                    } else {
                        false
                    }
                }
                Err(_) => false,
            };

            let event_gen = if is_async {
                Some(
                    transform
                        .cast::<IMFMediaEventGenerator>()
                        .with_context(|| {
                            format!(
                                "async MFT {} does not implement IMFMediaEventGenerator",
                                item.candidate.name
                            )
                        })?,
                )
            } else {
                None
            };

            // Configure low-latency mode and rate control BEFORE setting media types so MFTs
            // honor zero-reorder/low-latency buffering during type negotiation.
            let codec_api = transform.cast::<ICodecAPI>().ok();
            if let Some(api) = &codec_api {
                let low_latency = VARIANT::from(true);
                let cbr = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
                let bitrate = VARIANT::from(config.target_bitrate_kbps.saturating_mul(1000));
                // SAFETY: `api` is a valid `ICodecAPI` queried from `transform`; each `VARIANT`
                // lives across the synchronous `SetValue` call.
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &cbr);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bitrate);
                    if config.codec == VideoCodec::H264 {
                        let zero_b_pictures = VARIANT::from(H264_ZERO_B_PICTURE_COUNT);
                        let _ =
                            api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &zero_b_pictures);
                    }
                }
            }

            let mut input_ids = [0u32; 1];
            let mut output_ids = [0u32; 1];
            // SAFETY: Slices point to valid writable 1-element `u32` buffers.
            let (input_stream_id, output_stream_id) =
                match unsafe { transform.GetStreamIDs(&mut input_ids, &mut output_ids) } {
                    Ok(()) => (input_ids[0], output_ids[0]),
                    Err(err) if err.code() == E_NOTIMPL => (0, 0),
                    Err(err) => {
                        return Err(anyhow!(
                            "IMFTransform::GetStreamIDs failed for {}: {err}",
                            item.candidate.name
                        ));
                    }
                };

            let subtype = codec_subtype_guid(config.codec)?;

            // SAFETY: Media Foundation is initialized on this thread.
            let out_type = unsafe { MFCreateMediaType() }.context("MFCreateMediaType failed")?;
            // SAFETY: Setting standard video output media type attributes on `out_type`.
            unsafe {
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
                if mf_h264_zero_reorder_profile(config.codec).is_some() {
                    out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
                }
                out_type.SetUINT32(
                    &MF_MT_AVG_BITRATE,
                    config.target_bitrate_kbps.saturating_mul(1000),
                )?;
                out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
                out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(config.target_fps.max(1), 1))?;
                transform.SetOutputType(output_stream_id, &out_type, 0)?;
            }

            // SAFETY: Media Foundation is initialized on this thread.
            let in_type = unsafe { MFCreateMediaType() }.context("MFCreateMediaType failed")?;
            // SAFETY: Setting NV12 video input media type attributes on `in_type`.
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
                in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(config.target_fps.max(1), 1))?;
                transform.SetInputType(input_stream_id, &in_type, 0)?;
            }

            // SAFETY: `transform` has both input and output media types configured.
            unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }

            Ok(Self {
                codec_api,
                event_gen,
                transform,
                _activate_guard: activate_guard,
                is_async,
                event_state: MfAsyncEventState::default(),
                pending_outputs: VecDeque::new(),
                codec: config.codec,
                h264_param_sets: H264AnnexBParamSetCache::new(),
                backend: item.candidate.backend,
                name: item.candidate.name,
                input_stream_id,
                output_stream_id,
                width,
                height,
                pts_hns: 0,
            })
        }

        fn set_bitrate(&self, target_bitrate_kbps: u32) {
            if let Some(api) = &self.codec_api {
                let bitrate = VARIANT::from(target_bitrate_kbps.saturating_mul(1000));
                // SAFETY: `api` is a valid `ICodecAPI` interface; `bitrate` lives for the call.
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bitrate);
                }
            }
        }

        fn drain_async_events_no_wait(&mut self) -> Result<()> {
            let Some(event_gen) = self.event_gen.as_ref() else {
                return Ok(());
            };
            for _ in 0..MAX_MF_ASYNC_EVENT_POLLS {
                // SAFETY: `event_gen` is a valid `IMFMediaEventGenerator` on this MTA thread.
                match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(event) => {
                        // SAFETY: `event` is a valid `IMFMediaEvent` returned by `GetEvent`.
                        unsafe { event.GetStatus() }
                            .context("IMFMediaEvent::GetStatus failed")?
                            .ok()
                            .context("Media Foundation async event reported error status")?;
                        // SAFETY: Querying event type on a valid `IMFMediaEvent`.
                        let event_type =
                            unsafe { event.GetType() }.context("IMFMediaEvent::GetType failed")?;
                        self.event_state.record_event(event_type);
                    }
                    Err(err) if err.code().0 == MF_E_NO_EVENTS_AVAILABLE_RAW => break,
                    Err(err) => {
                        return Err(anyhow!(
                            "IMFMediaEventGenerator::GetEvent(NO_WAIT) failed: {err}"
                        ));
                    }
                }
            }
            Ok(())
        }

        fn wait_next_async_event(&mut self) -> Result<()> {
            let event_gen = self
                .event_gen
                .as_ref()
                .ok_or_else(|| anyhow!("async MFT missing IMFMediaEventGenerator"))?;
            // SAFETY: `event_gen` is a valid `IMFMediaEventGenerator` on this MTA thread.
            let event =
                unsafe { event_gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default()) }
                    .context("IMFMediaEventGenerator::GetEvent failed")?;
            // SAFETY: `event` is a valid `IMFMediaEvent` returned by `GetEvent`.
            unsafe { event.GetStatus() }
                .context("IMFMediaEvent::GetStatus failed")?
                .ok()
                .context("Media Foundation async event reported error status")?;
            // SAFETY: Querying event type on a valid `IMFMediaEvent`.
            let event_type = unsafe { event.GetType() }.context("IMFMediaEvent::GetType failed")?;
            self.event_state.record_event(event_type);
            Ok(())
        }

        fn wait_for_async_input_slot(&mut self) -> Result<()> {
            self.drain_async_events_no_wait()?;
            for _ in 0..MAX_MF_ASYNC_EVENT_POLLS {
                if self.event_state.consume_need_input() {
                    return Ok(());
                }
                if self.event_state.consume_have_output() {
                    match self.pull_output_once()? {
                        PullOutputResult::Produced {
                            payload,
                            is_keyframe,
                        } => {
                            self.pending_outputs.push_back((payload, is_keyframe));
                        }
                        PullOutputResult::StreamChange | PullOutputResult::NeedMoreInput => {}
                    }
                    self.drain_async_events_no_wait()?;
                    continue;
                }
                self.wait_next_async_event()?;
                self.drain_async_events_no_wait()?;
            }
            bail!(
                "Media Foundation async encoder MFT exceeded {MAX_MF_ASYNC_EVENT_POLLS} event polls waiting for METransformNeedInput"
            )
        }

        fn encode_nv12(
            &mut self,
            nv12: &[u8],
            target_fps: u32,
            force_keyframe: bool,
        ) -> Result<MfEncodeStepOutcome> {
            if self.is_async {
                self.wait_for_async_input_slot()?;
            }

            if force_keyframe && let Some(api) = &self.codec_api {
                let flag = VARIANT::from(1u32);
                // SAFETY: `api` is a valid `ICodecAPI`; `flag` lives across `SetValue`.
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &flag);
                }
            }

            let nv12_len = u32::try_from(nv12.len())
                .context("NV12 frame size exceeds u32 Media Foundation buffer limit")?;
            let duration_hns = (10_000_000i64 / i64::from(target_fps.max(1))).max(1);
            let pts_hns = self.pts_hns;
            self.pts_hns = self.pts_hns.saturating_add(duration_hns);

            // SAFETY: Creating an `IMFSample` and `IMFMediaBuffer` while Media Foundation is active.
            let sample = unsafe { MFCreateSample() }.context("MFCreateSample failed")?;
            // SAFETY: Allocating a contiguous memory buffer of `nv12_len` bytes.
            let buffer =
                unsafe { MFCreateMemoryBuffer(nv12_len) }.context("MFCreateMemoryBuffer failed")?;
            {
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                // SAFETY: `Lock` returns a writable pointer to at least `nv12_len` bytes; paired
                // unconditionally with `Unlock` below.
                unsafe { buffer.Lock(&mut dst_ptr, None, None) }
                    .context("IMFMediaBuffer::Lock failed")?;
                if dst_ptr.is_null() {
                    // SAFETY: Unlocking buffer locked above.
                    let _ = unsafe { buffer.Unlock() };
                    bail!("IMFMediaBuffer::Lock returned null pointer");
                }
                // SAFETY: `dst_ptr` points to `nv12.len()` writable bytes inside `buffer`,
                // non-overlapping with `nv12`.
                unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst_ptr, nv12.len()) };
                // SAFETY: Paired with `Lock` above.
                unsafe { buffer.Unlock() }.context("IMFMediaBuffer::Unlock failed")?;
            }
            // SAFETY: Setting populated byte length and attaching buffer + timestamps to `sample`.
            unsafe {
                buffer.SetCurrentLength(nv12_len)?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(pts_hns)?;
                sample.SetSampleDuration(duration_hns)?;
                self.transform
                    .ProcessInput(self.input_stream_id, &sample, 0)?;
            }

            if self.is_async {
                self.pull_output_async()
            } else {
                self.pull_output_sync()
            }
        }

        fn pull_output_once(&mut self) -> Result<PullOutputResult> {
            // SAFETY: Querying output stream flags/size on a configured `IMFTransform`.
            let stream_info = unsafe { self.transform.GetOutputStreamInfo(self.output_stream_id) }
                .context("IMFTransform::GetOutputStreamInfo failed")?;
            let provides_samples = (stream_info.dwFlags
                & ((MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32))
                != 0;

            let prealloc_sample = if provides_samples {
                None
            } else {
                let alloc_size = stream_info
                    .cbSize
                    .max(self.width.saturating_mul(self.height).saturating_mul(2))
                    .max(65_536);
                // SAFETY: Creating output sample + memory buffer owned by `MFT_OUTPUT_DATA_BUFFER`.
                let out_sample = unsafe { MFCreateSample() }.context("MFCreateSample failed")?;
                // SAFETY: Allocating `alloc_size` bytes for the MFT output buffer.
                let out_buffer = unsafe { MFCreateMemoryBuffer(alloc_size) }
                    .context("MFCreateMemoryBuffer failed")?;
                // SAFETY: Attaching `out_buffer` to `out_sample`.
                unsafe { out_sample.AddBuffer(&out_buffer)? };
                Some(out_sample)
            };

            let mut out_buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_stream_id,
                pSample: ManuallyDrop::new(prealloc_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status: u32 = 0;

            // SAFETY: `out_buffers` is a valid 1-element slice matching `output_stream_id`.
            let res = unsafe {
                self.transform
                    .ProcessOutput(0, &mut out_buffers, &mut status)
            };
            let [out_buf] = out_buffers;
            let produced_sample = ManuallyDrop::into_inner(out_buf.pSample);
            let _events = ManuallyDrop::into_inner(out_buf.pEvents);

            match res {
                Ok(()) => {
                    let sample = produced_sample
                        .ok_or_else(|| anyhow!("MFT ProcessOutput returned no sample"))?;
                    let (mut payload, is_keyframe) = extract_sample_payload(&sample)?;
                    if self.codec == VideoCodec::H264 {
                        payload = self
                            .h264_param_sets
                            .process_access_unit(payload, is_keyframe);
                    }
                    Ok(PullOutputResult::Produced {
                        payload,
                        is_keyframe,
                    })
                }
                Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.h264_param_sets.clear();
                    // SAFETY: Renegotiating updated output media type after stream change.
                    let new_out = unsafe {
                        self.transform
                            .GetOutputAvailableType(self.output_stream_id, 0)
                    }
                    .context("GetOutputAvailableType failed after stream change")?;
                    // SAFETY: Applying renegotiated output media type.
                    unsafe {
                        self.transform
                            .SetOutputType(self.output_stream_id, &new_out, 0)
                    }
                    .context("SetOutputType failed after stream change")?;
                    Ok(PullOutputResult::StreamChange)
                }
                Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    Ok(PullOutputResult::NeedMoreInput)
                }
                Err(err) => Err(anyhow!("IMFTransform::ProcessOutput failed: {err}")),
            }
        }

        fn pull_output_sync(&mut self) -> Result<MfEncodeStepOutcome> {
            for _attempt in 0..4 {
                match self.pull_output_once()? {
                    PullOutputResult::Produced {
                        payload,
                        is_keyframe,
                    } => {
                        return Ok(MfEncodeStepOutcome::Produced {
                            payload,
                            is_keyframe,
                        });
                    }
                    PullOutputResult::StreamChange => continue,
                    PullOutputResult::NeedMoreInput => {
                        return Ok(MfEncodeStepOutcome::NeedMoreInput);
                    }
                }
            }

            bail!("Media Foundation encoder MFT exceeded stream-change renegotiation attempts")
        }

        fn pull_output_async(&mut self) -> Result<MfEncodeStepOutcome> {
            if let Some((payload, is_keyframe)) = self.pending_outputs.pop_front() {
                return Ok(MfEncodeStepOutcome::Produced {
                    payload,
                    is_keyframe,
                });
            }

            self.drain_async_events_no_wait()?;
            for _ in 0..MAX_MF_ASYNC_EVENT_POLLS {
                if self.event_state.consume_have_output() {
                    match self.pull_output_once()? {
                        PullOutputResult::Produced {
                            payload,
                            is_keyframe,
                        } => {
                            return Ok(MfEncodeStepOutcome::Produced {
                                payload,
                                is_keyframe,
                            });
                        }
                        PullOutputResult::StreamChange => {
                            self.drain_async_events_no_wait()?;
                            continue;
                        }
                        PullOutputResult::NeedMoreInput => {
                            return Ok(MfEncodeStepOutcome::NeedMoreInput);
                        }
                    }
                }
                if self.event_state.pending_need_input > 0 {
                    return Ok(MfEncodeStepOutcome::NeedMoreInput);
                }
                self.wait_next_async_event()?;
                self.drain_async_events_no_wait()?;
            }

            bail!(
                "Media Foundation async encoder MFT exceeded {MAX_MF_ASYNC_EVENT_POLLS} event polls waiting for output"
            )
        }
    }

    impl Drop for ActiveMft {
        fn drop(&mut self) {
            // SAFETY: Flushing and ending stream before Rust drops `codec_api`, `event_gen`,
            // `transform`, and finally `_activate_guard` (`IMFActivate::ShutdownObject`).
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
    }

    fn extract_sample_payload(sample: &IMFSample) -> Result<(Vec<u8>, bool)> {
        // SAFETY: `sample` is a valid `IMFSample` returned by `ProcessOutput`.
        let is_keyframe =
            resolve_mf_clean_point(unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.ok());
        // SAFETY: Converting sample buffers into a single contiguous `IMFMediaBuffer`.
        let contig = unsafe { sample.ConvertToContiguousBuffer() }
            .context("IMFSample::ConvertToContiguousBuffer failed")?;
        let mut src_ptr: *mut u8 = std::ptr::null_mut();
        let mut current_len: u32 = 0;
        // SAFETY: `Lock` returns a readable pointer valid for `current_len` bytes until `Unlock`.
        unsafe { contig.Lock(&mut src_ptr, None, Some(&mut current_len)) }
            .context("output IMFMediaBuffer::Lock failed")?;
        let payload = if src_ptr.is_null() || current_len == 0 {
            Vec::new()
        } else {
            // SAFETY: `src_ptr` is valid and readable for `current_len` bytes while locked.
            unsafe { std::slice::from_raw_parts(src_ptr, current_len as usize) }.to_vec()
        };
        // SAFETY: Paired with `Lock` above.
        unsafe { contig.Unlock() }.context("output IMFMediaBuffer::Unlock failed")?;
        Ok((payload, is_keyframe))
    }

    enum WorkerCmd {
        Encode {
            frame: CapturedFrame,
            force_keyframe: bool,
            reply: mpsc::Sender<Result<(Option<VideoFrameMessage>, MfBackendKind)>>,
        },
        UpdateBitrate {
            kbps: u32,
            reply: mpsc::Sender<Result<()>>,
        },
        UpdateFramerate {
            fps: u32,
            reply: mpsc::Sender<Result<()>>,
        },
        Shutdown,
    }

    pub struct MfWorkerHandle {
        tx: mpsc::Sender<WorkerCmd>,
        join: Option<JoinHandle<()>>,
    }

    impl MfWorkerHandle {
        pub fn spawn(config: EncoderConfig) -> Result<(Self, MfBackendKind)> {
            let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
            let (init_tx, init_rx) = mpsc::channel::<Result<MfBackendKind>>();

            let join = thread::Builder::new()
                .name("perigee-mf-encoder".to_string())
                .spawn(move || worker_main(config, init_tx, cmd_rx))
                .context("failed to spawn Media Foundation encoder worker thread")?;

            let backend = init_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation encoder worker exited during init"))??;

            Ok((
                Self {
                    tx: cmd_tx,
                    join: Some(join),
                },
                backend,
            ))
        }

        pub fn encode_optional(
            &self,
            frame: CapturedFrame,
            force_keyframe: bool,
        ) -> Result<(Option<VideoFrameMessage>, MfBackendKind)> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(WorkerCmd::Encode {
                    frame,
                    force_keyframe,
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("Media Foundation encoder worker channel closed"))?;
            reply_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation encoder worker dropped encode reply"))?
        }

        pub fn update_bitrate(&self, kbps: u32) -> Result<()> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(WorkerCmd::UpdateBitrate {
                    kbps,
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("Media Foundation encoder worker channel closed"))?;
            reply_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation encoder worker dropped bitrate reply"))?
        }

        pub fn update_framerate(&self, fps: u32) -> Result<()> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(WorkerCmd::UpdateFramerate {
                    fps,
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("Media Foundation encoder worker channel closed"))?;
            reply_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation encoder worker dropped framerate reply"))?
        }

        pub fn shutdown(mut self) {
            let _ = self.tx.send(WorkerCmd::Shutdown);
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }

    struct EncoderWorkerState {
        config: EncoderConfig,
        active: Option<ActiveMft>,
        allow_hardware: bool,
        frame_counter: u64,
        pending_keyframe: bool,
        keyframe_pipeline: MfKeyframePipelineState,
    }

    fn worker_main(
        config: EncoderConfig,
        init_tx: mpsc::Sender<Result<MfBackendKind>>,
        cmd_rx: mpsc::Receiver<WorkerCmd>,
    ) {
        let _com_mf_guard = match ComMfGuard::init() {
            Ok(guard) => guard,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        let init_w = config.width.max(2) & !1;
        let init_h = config.height.max(2) & !1;
        let active = match ActiveMft::open(&config, init_w, init_h, config.enable_hardware_accel) {
            Ok(mft) => Some(mft),
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };
        let allow_hardware = active
            .as_ref()
            .map(|m| m.backend == MfBackendKind::Hardware)
            .unwrap_or(false);
        let initial_backend = active
            .as_ref()
            .map(|m| m.backend)
            .unwrap_or(MfBackendKind::Software);
        let _ = init_tx.send(Ok(initial_backend));

        let mut keyframe_pipeline = MfKeyframePipelineState::new();
        keyframe_pipeline.on_mft_opened(false);

        let mut state = EncoderWorkerState {
            config,
            active,
            allow_hardware,
            frame_counter: 0,
            pending_keyframe: false,
            keyframe_pipeline,
        };

        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Encode {
                    frame,
                    force_keyframe,
                    reply,
                } => {
                    let result = encode_on_worker(&mut state, &frame, force_keyframe);
                    let _ = reply.send(result);
                }
                WorkerCmd::UpdateBitrate { kbps, reply } => {
                    state.config.target_bitrate_kbps = kbps;
                    if let Some(mft) = &state.active {
                        mft.set_bitrate(kbps);
                    }
                    let _ = reply.send(Ok(()));
                }
                WorkerCmd::UpdateFramerate { fps, reply } => {
                    state.config.target_fps = fps;
                    let _ = reply.send(Ok(()));
                }
                WorkerCmd::Shutdown => break,
            }
        }

        // Explicitly drop ActiveMft before `_com_mf_guard` runs `MFShutdown` + `CoUninitialize`.
        drop(state.active);
    }

    fn fallback_to_software_on_worker(
        state: &mut EncoderWorkerState,
        nv12: &[u8],
        width: u32,
        height: u32,
        err: &anyhow::Error,
    ) -> Result<(MfEncodeStepOutcome, MfBackendKind)> {
        warn!(
            codec = ?state.config.codec,
            error = %err,
            "Hardware Media Foundation MFT failed; falling back to software MFT"
        );
        state.allow_hardware = false;
        state.active = None;
        state.keyframe_pipeline.on_mft_opened(false);
        let mut sw_mft = ActiveMft::open(&state.config, width, height, false)?;
        let sw_backend = sw_mft.backend;
        let sw_outcome = sw_mft.encode_nv12(nv12, state.config.target_fps, true)?;
        state.active = Some(sw_mft);
        Ok((sw_outcome, sw_backend))
    }

    fn encode_on_worker(
        state: &mut EncoderWorkerState,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<(Option<VideoFrameMessage>, MfBackendKind)> {
        let nv12 = bgra_or_rgba_to_nv12(frame)?;
        let next_frame_number = state.frame_counter + 1;
        let keyframe_interval = u64::from(state.config.keyframe_interval.max(1));
        let need_keyframe = state.pending_keyframe
            || next_frame_number == 1
            || force_keyframe
            || next_frame_number.is_multiple_of(keyframe_interval);

        let needs_reopen = match state.active.as_ref() {
            Some(mft) => mft.width != frame.width || mft.height != frame.height,
            None => true,
        };
        if needs_reopen {
            state.active = None;
            state.keyframe_pipeline.on_mft_opened(false);
            state.active = Some(ActiveMft::open(
                &state.config,
                frame.width,
                frame.height,
                state.allow_hardware,
            )?);
        }

        let active_backend = state
            .active
            .as_ref()
            .map(|m| m.backend)
            .unwrap_or(MfBackendKind::Software);
        let active_is_hardware = active_backend == MfBackendKind::Hardware;

        let force_input_keyframe = state
            .keyframe_pipeline
            .should_force_keyframe_on_input(need_keyframe);
        let encode_attempt = state
            .active
            .as_mut()
            .ok_or_else(|| anyhow!("Media Foundation MFT not initialized"))?
            .encode_nv12(&nv12, state.config.target_fps, force_input_keyframe);

        let (payload, is_keyframe, backend, next_pending_keyframe) = match encode_attempt {
            Ok(MfEncodeStepOutcome::NeedMoreInput) => {
                state.keyframe_pipeline.on_need_more_input(need_keyframe);
                if need_keyframe {
                    state.pending_keyframe = true;
                }
                return Ok((None, active_backend));
            }
            Ok(MfEncodeStepOutcome::Produced {
                payload,
                is_keyframe,
            }) => match state
                .keyframe_pipeline
                .on_produced(need_keyframe, is_keyframe)
            {
                MfEncodeOutcomeAction::EmitFrame {
                    is_keyframe,
                    keep_pending_keyframe,
                } => (payload, is_keyframe, active_backend, keep_pending_keyframe),
                MfEncodeOutcomeAction::ReopenOnce => {
                    debug!(
                        codec = ?state.config.codec,
                        "Media Foundation encoder MFT did not set MFSampleExtension_CleanPoint on forced keyframe; reopening MFT once"
                    );
                    state.active = None;
                    state.keyframe_pipeline.on_mft_opened(true);

                    let reopen_result: Result<(MfEncodeStepOutcome, MfBackendKind)> =
                        match ActiveMft::open(
                            &state.config,
                            frame.width,
                            frame.height,
                            state.allow_hardware,
                        ) {
                            Ok(mut reopened) => {
                                let reopened_backend = reopened.backend;
                                let reopened_is_hardware =
                                    reopened_backend == MfBackendKind::Hardware;
                                match reopened.encode_nv12(&nv12, state.config.target_fps, true) {
                                    Ok(retry) => {
                                        state.active = Some(reopened);
                                        Ok((retry, reopened_backend))
                                    }
                                    Err(err) => {
                                        if state.allow_hardware && reopened_is_hardware {
                                            fallback_to_software_on_worker(
                                                state,
                                                &nv12,
                                                frame.width,
                                                frame.height,
                                                &err,
                                            )
                                        } else {
                                            Err(err)
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                if state.allow_hardware {
                                    fallback_to_software_on_worker(
                                        state,
                                        &nv12,
                                        frame.width,
                                        frame.height,
                                        &err,
                                    )
                                } else {
                                    Err(err)
                                }
                            }
                        };

                    let (retry, retry_backend) = reopen_result?;
                    match retry {
                        MfEncodeStepOutcome::Produced {
                            payload,
                            is_keyframe,
                        } => {
                            if is_keyframe {
                                let _ = state.keyframe_pipeline.on_produced(true, true);
                            }
                            (payload, is_keyframe, retry_backend, false)
                        }
                        MfEncodeStepOutcome::NeedMoreInput => {
                            state.keyframe_pipeline.on_need_more_input(true);
                            state.pending_keyframe = true;
                            return Ok((None, retry_backend));
                        }
                    }
                }
            },
            Err(err) => {
                match classify_mf_encode_error(state.allow_hardware, active_is_hardware, false) {
                    MfWorkerDisposition::FallbackToSoftware => {
                        let (sw_outcome, sw_backend) = fallback_to_software_on_worker(
                            state,
                            &nv12,
                            frame.width,
                            frame.height,
                            &err,
                        )?;
                        match sw_outcome {
                            MfEncodeStepOutcome::Produced {
                                payload,
                                is_keyframe,
                            } => {
                                if is_keyframe {
                                    let _ = state.keyframe_pipeline.on_produced(true, true);
                                }
                                (payload, is_keyframe, sw_backend, false)
                            }
                            MfEncodeStepOutcome::NeedMoreInput => {
                                state.keyframe_pipeline.on_need_more_input(true);
                                state.pending_keyframe = true;
                                return Ok((None, sw_backend));
                            }
                        }
                    }
                    MfWorkerDisposition::ResetActive => {
                        state.active = None;
                        return Err(err);
                    }
                    MfWorkerDisposition::KeepActive => {
                        return Err(err);
                    }
                }
            }
        };

        state.pending_keyframe = next_pending_keyframe;
        state.frame_counter = next_frame_number;

        Ok((
            Some(VideoFrameMessage {
                frame_id: state.frame_counter,
                monitor_id: frame.display_id,
                timestamp_us: frame.timestamp_us,
                codec: state.config.codec,
                is_keyframe,
                width: frame.width,
                height: frame.height,
                stride: frame.width,
                format: PixelFormat::NV12,
                payload,
            }),
            backend,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: fn() = || {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MediaFoundationVideoEncoder>();
    };

    #[test]
    fn test_select_mf_encoder_candidate_prefers_hw_with_sw_fallback() {
        let candidates = vec![
            MfEncoderCandidate {
                name: "Software H264 MFT".to_string(),
                codec: VideoCodec::H264,
                backend: MfBackendKind::Software,
            },
            MfEncoderCandidate {
                name: "Hardware H264 MFT".to_string(),
                codec: VideoCodec::H264,
                backend: MfBackendKind::Hardware,
            },
            MfEncoderCandidate {
                name: "Software AV1 MFT".to_string(),
                codec: VideoCodec::AV1,
                backend: MfBackendKind::Software,
            },
        ];

        // Prefer hardware when available.
        let h264_hw = select_mf_encoder_candidate(&candidates, VideoCodec::H264, true)
            .expect("H.264 candidate should be found");
        assert_eq!(h264_hw.backend, MfBackendKind::Hardware);
        assert_eq!(h264_hw.name, "Hardware H264 MFT");

        // Prefer software when prefer_hardware == false.
        let h264_sw = select_mf_encoder_candidate(&candidates, VideoCodec::H264, false)
            .expect("H.264 software candidate should be found");
        assert_eq!(h264_sw.backend, MfBackendKind::Software);
        assert_eq!(h264_sw.name, "Software H264 MFT");

        // Fall back to software when no hardware candidate exists for AV1.
        let av1_fallback = select_mf_encoder_candidate(&candidates, VideoCodec::AV1, true)
            .expect("AV1 software fallback should be found");
        assert_eq!(av1_fallback.backend, MfBackendKind::Software);
        assert_eq!(av1_fallback.name, "Software AV1 MFT");

        // Absent codec returns None.
        assert!(select_mf_encoder_candidate(&candidates, VideoCodec::RawBgra, true).is_none());
        assert!(select_mf_encoder_candidate(&[], VideoCodec::AV1, true).is_none());

        // Unsupported codecs are rejected unconditionally on all platforms.
        let raw_err = MediaFoundationVideoEncoder::new(EncoderConfig {
            codec: VideoCodec::RawBgra,
            ..EncoderConfig::default()
        });
        assert!(raw_err.is_err(), "RawBgra must be rejected");

        #[cfg(not(target_os = "windows"))]
        {
            assert!(available_mf_encoder_codecs().is_empty());
            let av1_err = MediaFoundationVideoEncoder::new(EncoderConfig {
                codec: VideoCodec::AV1,
                ..EncoderConfig::default()
            });
            assert!(av1_err.is_err(), "AV1 MF encoder must fail off-Windows");
            let h264_err = MediaFoundationVideoEncoder::new(EncoderConfig {
                codec: VideoCodec::H264,
                ..EncoderConfig::default()
            });
            assert!(h264_err.is_err(), "H264 MF encoder must fail off-Windows");
        }
    }

    #[test]
    fn test_mf_async_event_state_tracks_need_input_have_output_and_drain() {
        let mut state = MfAsyncEventState::default();
        assert_eq!(state.pending_need_input, 0);
        assert_eq!(state.pending_have_output, 0);
        assert!(!state.drain_complete);

        state.record_event(ME_TRANSFORM_NEED_INPUT);
        state.record_event(ME_TRANSFORM_NEED_INPUT);
        state.record_event(ME_TRANSFORM_HAVE_OUTPUT);
        state.record_event(ME_TRANSFORM_MARKER);
        state.record_event(9999);
        state.record_event(ME_TRANSFORM_DRAIN_COMPLETE);

        assert_eq!(state.pending_need_input, 2);
        assert_eq!(state.pending_have_output, 1);
        assert!(state.drain_complete);

        assert!(state.consume_need_input());
        assert_eq!(state.pending_need_input, 1);
        assert!(state.consume_need_input());
        assert_eq!(state.pending_need_input, 0);
        assert!(!state.consume_need_input());

        assert!(state.consume_have_output());
        assert_eq!(state.pending_have_output, 0);
        assert!(!state.consume_have_output());
    }

    #[test]
    fn test_mf_encode_error_disposition_preserves_active_on_need_more_input() {
        assert_eq!(
            classify_mf_encode_error(true, true, true),
            MfWorkerDisposition::KeepActive
        );
        assert_eq!(
            classify_mf_encode_error(false, false, true),
            MfWorkerDisposition::KeepActive
        );
        assert_eq!(
            classify_mf_encode_error(true, true, false),
            MfWorkerDisposition::FallbackToSoftware
        );
        assert_eq!(
            classify_mf_encode_error(true, false, false),
            MfWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_encode_error(false, true, false),
            MfWorkerDisposition::ResetActive
        );
    }

    #[test]
    fn test_resolve_mf_clean_point_never_fabricates_keyframe() {
        assert!(!resolve_mf_clean_point(None));
        assert!(!resolve_mf_clean_point(Some(0)));
        assert!(resolve_mf_clean_point(Some(1)));
    }

    #[test]
    fn test_mf_keyframe_pipeline_allows_buffered_p_frames_without_reopen() {
        let mut pipeline = MfKeyframePipelineState::new();
        pipeline.on_mft_opened(false);
        assert_eq!(pipeline.buffered_in_flight(), 0);
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(!pipeline.reopened_without_clean_point());

        // 2 warm-up NeedMoreInput frames fill the MFT pipeline to depth 2.
        pipeline.on_need_more_input(true);
        assert_eq!(pipeline.buffered_in_flight(), 1);
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(0));

        pipeline.on_need_more_input(true);
        assert_eq!(pipeline.buffered_in_flight(), 2);
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(0));

        // Initial keyframe emerges, clearing the awaiting window while preserving depth 2.
        assert_eq!(
            pipeline.on_produced(true, true),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            }
        );
        assert_eq!(pipeline.buffered_in_flight(), 2);
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(!pipeline.reopened_without_clean_point());

        // 10 steady-state Produced P-frames preserve buffered_in_flight == 2.
        for _ in 0..10 {
            assert_eq!(
                pipeline.on_produced(false, false),
                MfEncodeOutcomeAction::EmitFrame {
                    is_keyframe: false,
                    keep_pending_keyframe: false,
                }
            );
            assert_eq!(pipeline.buffered_in_flight(), 2);
            assert_eq!(pipeline.awaiting_keyframe_window(), None);
        }

        // Periodic keyframe_interval / LossReport forced-keyframe call:
        // first 2 outputs are earlier buffered P-frames -> emitted without ReopenOnce.
        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: true,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(1));
        assert!(!pipeline.reopened_without_clean_point());

        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: true,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(0));
        assert!(!pipeline.reopened_without_clean_point());

        // 3rd output is the forced keyframe -> clears window and pending_keyframe.
        assert_eq!(
            pipeline.on_produced(true, true),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert_eq!(pipeline.buffered_in_flight(), 2);
        assert!(!pipeline.reopened_without_clean_point());
    }

    #[test]
    fn test_mf_keyframe_pipeline_one_shot_reopen_prevents_livelock() {
        let mut pipeline = MfKeyframePipelineState::new();
        pipeline.on_mft_opened(false);

        // Forced keyframe with 0 buffered frames producing is_keyframe == false -> ReopenOnce.
        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::ReopenOnce
        );
        assert!(pipeline.reopened_without_clean_point());

        // Reopen preserves the one-shot guard.
        pipeline.on_mft_opened(true);
        assert_eq!(pipeline.buffered_in_flight(), 0);
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(pipeline.reopened_without_clean_point());

        // After NeedMoreInput, a Produced { is_keyframe: false } must NOT trigger a second reopen.
        pipeline.on_need_more_input(true);
        assert_eq!(pipeline.buffered_in_flight(), 1);
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(0));

        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: false,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(pipeline.reopened_without_clean_point());

        // Once a true CleanPoint keyframe arrives later, the reopen guard resets to false.
        assert_eq!(
            pipeline.on_produced(false, true),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            }
        );
        assert!(!pipeline.reopened_without_clean_point());
    }

    #[test]
    fn test_mf_keyframe_pipeline_suppresses_repeated_force_keyframe_while_draining_window() {
        let mut pipeline = MfKeyframePipelineState::new();
        pipeline.on_mft_opened(false);

        // Before any request, forcing is allowed only when a keyframe is needed.
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(pipeline.should_force_keyframe_on_input(true));

        // Depth-2 warm-up: first input requests a keyframe; subsequent warm-up inputs must not
        // re-assert force_keyframe while awaiting_keyframe_window is active.
        pipeline.on_need_more_input(true);
        assert_eq!(pipeline.buffered_in_flight(), 1);
        assert!(pipeline.awaiting_keyframe_window().is_some());
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(!pipeline.should_force_keyframe_on_input(true));

        pipeline.on_need_more_input(true);
        assert_eq!(pipeline.buffered_in_flight(), 2);
        assert!(pipeline.awaiting_keyframe_window().is_some());
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(!pipeline.should_force_keyframe_on_input(true));

        // Initial CleanPoint clears awaiting_keyframe_window; forcing is allowed again.
        assert_eq!(
            pipeline.on_produced(true, true),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(pipeline.should_force_keyframe_on_input(true));

        // Steady-state P-frame leaves awaiting_keyframe_window as None.
        assert_eq!(
            pipeline.on_produced(false, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: false,
            }
        );
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(pipeline.should_force_keyframe_on_input(true));

        // Mid-stream keyframe request: first 2 outputs are buffered pre-keyframe P-frames.
        // Force is suppressed on every draining frame while awaiting_keyframe_window.is_some().
        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: true,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(1));
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(!pipeline.should_force_keyframe_on_input(true));

        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: true,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), Some(0));
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(!pipeline.should_force_keyframe_on_input(true));

        // Requested CleanPoint arrives -> window clears and future requests can force again.
        assert_eq!(
            pipeline.on_produced(true, true),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: true,
                keep_pending_keyframe: false,
            }
        );
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(pipeline.should_force_keyframe_on_input(true));

        // Reopening the MFT also clears an active window and re-enables forcing.
        assert_eq!(
            pipeline.on_produced(true, false),
            MfEncodeOutcomeAction::EmitFrame {
                is_keyframe: false,
                keep_pending_keyframe: true,
            }
        );
        assert!(pipeline.awaiting_keyframe_window().is_some());
        assert!(!pipeline.should_force_keyframe_on_input(true));

        pipeline.on_mft_opened(true);
        assert_eq!(pipeline.awaiting_keyframe_window(), None);
        assert!(!pipeline.should_force_keyframe_on_input(false));
        assert!(pipeline.should_force_keyframe_on_input(true));
    }

    #[test]
    fn test_mf_h264_zero_reorder_profile_and_param_set_cache_prepends_missing_sps_pps() {
        assert_eq!(
            mf_h264_zero_reorder_profile(VideoCodec::H264),
            Some(H264_BASELINE_PROFILE_ID)
        );
        assert_eq!(H264_BASELINE_PROFILE_ID, 66);
        assert_eq!(H264_ZERO_B_PICTURE_COUNT, 0);
        assert_eq!(mf_h264_zero_reorder_profile(VideoCodec::AV1), None);
        assert_eq!(mf_h264_zero_reorder_profile(VideoCodec::RawBgra), None);

        let mut cache = H264AnnexBParamSetCache::new();
        assert!(!cache.has_sps());
        assert!(!cache.has_pps());

        // 4-byte Annex-B SPS containing an emulation-prevention sequence (00 00 03),
        // followed by a 3-byte Annex-B PPS and a 4-byte Annex-B IDR slice.
        let sps = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x00, 0x03, 0x1F];
        let pps = vec![0x00, 0x00, 0x01, 0x68, 0xCE, 0x3C, 0x80];
        let idr = vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21];
        let aud = vec![0x00, 0x00, 0x00, 0x01, 0x09, 0x10];
        let p_frame = vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x22, 0x33];

        // Initial keyframe with SPS + PPS + IDR: cached with zero duplication.
        let mut initial_kf = Vec::new();
        initial_kf.extend_from_slice(&sps);
        initial_kf.extend_from_slice(&pps);
        initial_kf.extend_from_slice(&idr);
        let processed_initial = cache.process_access_unit(initial_kf.clone(), true);
        assert_eq!(processed_initial, initial_kf);
        assert!(cache.has_sps());
        assert!(cache.has_pps());

        // Non-IDR P-frame must be returned unmodified.
        assert_eq!(cache.process_access_unit(p_frame.clone(), false), p_frame);

        // Mid-stream forced IDR without SPS/PPS: prepends [SPS][PPS] for both
        // is_keyframe = true and is_keyframe = false.
        let mut expected_idr = Vec::new();
        expected_idr.extend_from_slice(&sps);
        expected_idr.extend_from_slice(&pps);
        expected_idr.extend_from_slice(&idr);
        assert_eq!(cache.process_access_unit(idr.clone(), true), expected_idr);
        assert_eq!(cache.process_access_unit(idr.clone(), false), expected_idr);

        // Leading AUD + IDR preserves [AUD][SPS][PPS][IDR] ordering.
        let mut aud_idr = Vec::new();
        aud_idr.extend_from_slice(&aud);
        aud_idr.extend_from_slice(&idr);
        let mut expected_aud_idr = Vec::new();
        expected_aud_idr.extend_from_slice(&aud);
        expected_aud_idr.extend_from_slice(&sps);
        expected_aud_idr.extend_from_slice(&pps);
        expected_aud_idr.extend_from_slice(&idr);
        assert_eq!(cache.process_access_unit(aud_idr, true), expected_aud_idr);

        // SPS-only IDR updates cached SPS and inserts cached PPS immediately after SPS.
        let sps_v2 = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xE0, 0x28];
        let mut sps_only_idr = Vec::new();
        sps_only_idr.extend_from_slice(&sps_v2);
        sps_only_idr.extend_from_slice(&idr);
        let mut expected_sps_v2_idr = Vec::new();
        expected_sps_v2_idr.extend_from_slice(&sps_v2);
        expected_sps_v2_idr.extend_from_slice(&pps);
        expected_sps_v2_idr.extend_from_slice(&idr);
        assert_eq!(
            cache.process_access_unit(sps_only_idr, true),
            expected_sps_v2_idr
        );
        // Subsequent IDR-only payload uses the updated SPS.
        assert_eq!(
            cache.process_access_unit(idr.clone(), true),
            expected_sps_v2_idr
        );

        // PPS-only IDR updates cached PPS and inserts cached SPS before PPS.
        let pps_v2 = vec![0x00, 0x00, 0x01, 0x68, 0xEE, 0x06, 0xF2];
        let mut pps_only_idr = Vec::new();
        pps_only_idr.extend_from_slice(&pps_v2);
        pps_only_idr.extend_from_slice(&idr);
        let mut expected_pps_v2_idr = Vec::new();
        expected_pps_v2_idr.extend_from_slice(&sps_v2);
        expected_pps_v2_idr.extend_from_slice(&pps_v2);
        expected_pps_v2_idr.extend_from_slice(&idr);
        assert_eq!(
            cache.process_access_unit(pps_only_idr, true),
            expected_pps_v2_idr
        );

        // Empty, non-Annex-B, and truncated start-code payloads never panic and stay unmodified.
        assert_eq!(
            cache.process_access_unit(Vec::new(), true),
            Vec::<u8>::new()
        );
        assert_eq!(
            cache.process_access_unit(vec![0xDE, 0xAD, 0xBE, 0xEF], true),
            vec![0xDE, 0xAD, 0xBE, 0xEF]
        );
        assert_eq!(
            cache.process_access_unit(vec![0x00, 0x00, 0x01], true),
            vec![0x00, 0x00, 0x01]
        );
        assert_eq!(
            cache.process_access_unit(vec![0x00, 0x00, 0x00, 0x01], false),
            vec![0x00, 0x00, 0x00, 0x01]
        );

        // clear() resets cached parameter sets so stale SPS/PPS are no longer prepended.
        cache.clear();
        assert!(!cache.has_sps());
        assert!(!cache.has_pps());
        assert_eq!(cache.process_access_unit(idr.clone(), true), idr);
    }
}
