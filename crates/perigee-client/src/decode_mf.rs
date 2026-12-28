//! Windows Media Foundation HW/SW MFT video decoder (`AV1` primary, `H264` baseline) and
//! cross-platform `NV12` -> `Bgra8` color conversion.
//!
//! Pure-Rust candidate selection, `NV12` -> `Bgra8` conversion, and cross-platform types compile
//! on all OSes; Win32 COM MTA and `IMFTransform` FFI calls are gated under
//! `#[cfg(target_os = "windows")]` and run on a dedicated internal worker thread so
//! [`MediaFoundationVideoDecoder`] is cleanly `Send + Sync`.

use anyhow::{Result, anyhow, bail};

use perigee_protocol::{VideoCodec, VideoFrameMessage};

use crate::decode::VideoDecoder;
use crate::render::DecodedFrameSurface;

/// Execution backend selected for a Windows Media Foundation video decoder MFT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfDecoderBackendKind {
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

/// Maximum number of `IMFMediaEventGenerator::GetEvent` polls per decode step before failing.
pub const MAX_MF_ASYNC_EVENT_POLLS: usize = 64;

/// Tracks queued `IMFMediaEventGenerator` tokens for an asynchronous Media Foundation decoder MFT.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MfDecoderAsyncEventState {
    pub pending_need_input: usize,
    pub pending_have_output: usize,
    pub drain_complete: bool,
}

impl MfDecoderAsyncEventState {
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

/// Outcome of submitting a single compressed video frame to an active Media Foundation decoder MFT.
#[derive(Debug, Clone, PartialEq)]
pub enum MfDecodeStepOutcome {
    Produced(DecodedFrameSurface),
    NeedMoreInput,
}

/// Worker-level disposition after a Media Foundation decoder error or buffering signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfDecoderWorkerDisposition {
    KeepActive,
    FallbackToSoftware,
    /// Disable hardware (`*allow_hardware = false`) and drop `*active = None` without trying
    /// to decode a non-keyframe delta frame on a brand-new software MFT, so the next LossReport
    /// keyframe opens the software MFT cleanly instead of reopening the failing hardware MFT.
    DisableHardwareAndReset,
    ResetActive,
}

/// Classifies how the Media Foundation decoder worker should handle an error or buffering signal,
/// accounting for whether a keyframe has already been submitted since the active MFT was opened.
pub fn classify_mf_decode_error_with_history(
    allow_hardware: bool,
    has_decoded_frame: bool,
    frame_is_keyframe: bool,
    saw_keyframe_since_open: bool,
    active_is_hardware: bool,
    is_need_more_input: bool,
) -> MfDecoderWorkerDisposition {
    if is_need_more_input {
        MfDecoderWorkerDisposition::KeepActive
    } else if allow_hardware && active_is_hardware && !has_decoded_frame {
        if frame_is_keyframe {
            MfDecoderWorkerDisposition::FallbackToSoftware
        } else if saw_keyframe_since_open {
            MfDecoderWorkerDisposition::DisableHardwareAndReset
        } else {
            MfDecoderWorkerDisposition::ResetActive
        }
    } else {
        MfDecoderWorkerDisposition::ResetActive
    }
}

/// Classifies how the Media Foundation decoder worker should handle an error or buffering signal.
pub fn classify_mf_decode_error(
    allow_hardware: bool,
    has_decoded_frame: bool,
    frame_is_keyframe: bool,
    active_is_hardware: bool,
    is_need_more_input: bool,
) -> MfDecoderWorkerDisposition {
    classify_mf_decode_error_with_history(
        allow_hardware,
        has_decoded_frame,
        frame_is_keyframe,
        false,
        active_is_hardware,
        is_need_more_input,
    )
}

/// Candidate Media Foundation video decoder discovered via `MFTEnumEx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MfDecoderCandidate {
    /// Friendly display name reported by `MFT_FRIENDLY_NAME_Attribute`.
    pub name: String,
    /// Video codec decoded by this candidate (`AV1` or `H264`).
    pub codec: VideoCodec,
    /// Whether this candidate is hardware-backed or software-backed.
    pub backend: MfDecoderBackendKind,
}

/// Converts a BT.601 studio-range `NV12` buffer (respecting `stride >= width`) into a tightly
/// packed `Bgra8` buffer (`width * height * 4` bytes, alpha `0xFF`).
///
/// Validates non-zero even dimensions (`>= 2x2`), `stride >= width`, and sufficient input bytes
/// for both the Y plane and interleaved UV plane.
pub fn nv12_to_bgra8(nv12: &[u8], width: u32, height: u32, stride: u32) -> Result<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let s = stride as usize;

    if w < 2 || h < 2 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        bail!(
            "NV12 to BGRA8 conversion requires even non-zero dimensions >= 2x2, got {width}x{height}"
        );
    }
    if s < w {
        bail!("NV12 stride {stride} is smaller than width {width}");
    }

    let uv_rows = h / 2;
    let y_plane_bytes = s.checked_mul(h).ok_or_else(|| {
        anyhow!("NV12 Y plane size overflow for {width}x{height} stride {stride}")
    })?;
    let total_rows = h
        .checked_add(uv_rows)
        .ok_or_else(|| anyhow!("NV12 total row count overflow for {width}x{height}"))?;
    let required_bytes = s
        .checked_mul(total_rows - 1)
        .and_then(|v| v.checked_add(w))
        .ok_or_else(|| anyhow!("NV12 buffer size overflow for {width}x{height} stride {stride}"))?;
    if nv12.len() < required_bytes {
        bail!(
            "NV12 buffer length {} is smaller than required {required_bytes} bytes for {width}x{height} stride {stride}",
            nv12.len()
        );
    }

    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| anyhow!("BGRA8 output size overflow for {width}x{height}"))?;
    let mut bgra = vec![0u8; out_len];

    for row in 0..h {
        let y_row_offset = row * s;
        let uv_row_offset = y_plane_bytes + (row / 2) * s;
        let dst_row_offset = row * w * 4;

        for col in 0..w {
            let y = i32::from(nv12[y_row_offset + col]);
            let uv_col = col & !1;
            let u = i32::from(nv12[uv_row_offset + uv_col]);
            let v = i32::from(nv12[uv_row_offset + uv_col + 1]);

            let c = (y - 16).max(0);
            let d = u - 128;
            let e = v - 128;

            let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
            let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
            let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;

            let dst = dst_row_offset + col * 4;
            bgra[dst] = b;
            bgra[dst + 1] = g;
            bgra[dst + 2] = r;
            bgra[dst + 3] = 0xFF;
        }
    }

    Ok(bgra)
}

/// Selects the best matching [`MfDecoderCandidate`] for `codec`.
///
/// When `prefer_hardware` is `true`, [`MfDecoderBackendKind::Hardware`] candidates are preferred
/// ahead of [`MfDecoderBackendKind::Software`]. When `prefer_hardware` is `false`, software
/// candidates are preferred first with hardware fallback. Returns `None` if no candidate matches
/// `codec`.
pub fn select_mf_decoder_candidate(
    candidates: &[MfDecoderCandidate],
    codec: VideoCodec,
    prefer_hardware: bool,
) -> Option<&MfDecoderCandidate> {
    let preferred = if prefer_hardware {
        MfDecoderBackendKind::Hardware
    } else {
        MfDecoderBackendKind::Software
    };
    let fallback = if prefer_hardware {
        MfDecoderBackendKind::Software
    } else {
        MfDecoderBackendKind::Hardware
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

/// Probes available Windows Media Foundation video decoder codecs in priority order
/// (`[VideoCodec::AV1, VideoCodec::H264]`).
///
/// On non-Windows platforms this always returns an empty vector.
pub fn available_mf_decoder_codecs() -> Vec<VideoCodec> {
    #[cfg(target_os = "windows")]
    {
        win_mf::available_codecs()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Windows Media Foundation (`IMFTransform`) video decoder supporting `VideoCodec::AV1` and
/// `VideoCodec::H264`, outputting `PixelFormat::Bgra8` for DX12 `wgpu` presentation.
///
/// On Windows, all COM MTA (`CoInitializeEx(COINIT_MULTITHREADED)`) and `IMFTransform` state is
/// confined to a dedicated worker thread, guaranteeing `Send + Sync` safety under
/// `tokio::task::spawn_blocking` and deterministic teardown (`IMFTransform` drop -> `MFShutdown`
/// -> `CoUninitialize`) on [`Drop`].
pub struct MediaFoundationVideoDecoder {
    codec: VideoCodec,
    backend: MfDecoderBackendKind,
    #[cfg(target_os = "windows")]
    worker: std::sync::Mutex<Option<win_mf::MfDecoderWorkerHandle>>,
}

impl MediaFoundationVideoDecoder {
    /// Creates a new Windows Media Foundation decoder for `VideoCodec::AV1` or `VideoCodec::H264`.
    pub fn new(codec: VideoCodec, prefer_hardware: bool) -> Result<Self> {
        if !matches!(codec, VideoCodec::AV1 | VideoCodec::H264) {
            bail!("MediaFoundationVideoDecoder only supports AV1 and H264, got {codec:?}");
        }

        #[cfg(target_os = "windows")]
        {
            let (worker, backend) = win_mf::MfDecoderWorkerHandle::spawn(codec, prefer_hardware)?;
            Ok(Self {
                codec,
                backend,
                worker: std::sync::Mutex::new(Some(worker)),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = prefer_hardware;
            bail!("Windows Media Foundation video decoder is only available on Windows")
        }
    }

    /// Returns the video codec configured for this decoder.
    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Returns whether this decoder instance is backed by a hardware or software MFT.
    pub fn backend_kind(&self) -> MfDecoderBackendKind {
        self.backend
    }
}

impl VideoDecoder for MediaFoundationVideoDecoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        match self.decode_optional(frame)? {
            Some(surface) => Ok(surface),
            None => bail!(
                "Media Foundation decoder MFT returned MF_E_TRANSFORM_NEED_MORE_INPUT while buffering input frames"
            ),
        }
    }

    fn decode_optional(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> Result<Option<DecodedFrameSurface>> {
        if frame.codec != self.codec {
            bail!(
                "MediaFoundationVideoDecoder configured for {:?}, got {:?}",
                self.codec,
                frame.codec
            );
        }
        if frame.payload.is_empty() {
            bail!("cannot decode empty {:?} frame payload", frame.codec);
        }

        #[cfg(target_os = "windows")]
        {
            let guard = self
                .worker
                .lock()
                .map_err(|_| anyhow!("Media Foundation decoder worker mutex poisoned"))?;
            let worker = guard
                .as_ref()
                .ok_or_else(|| anyhow!("Media Foundation decoder worker has stopped"))?;
            let (surface, active_backend) = worker.decode_optional(frame.clone())?;
            self.backend = active_backend;
            Ok(surface)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = frame;
            bail!("Windows Media Foundation video decoder is only available on Windows")
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for MediaFoundationVideoDecoder {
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
        CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFMediaType,
        IMFSample, IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MF_E_NO_MORE_TYPES,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
        MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264,
        MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{GUID, Interface};

    use perigee_protocol::{PixelFormat, VideoCodec, VideoFrameMessage};

    use super::{
        MAX_MF_ASYNC_EVENT_POLLS, MF_E_NO_EVENTS_AVAILABLE_RAW, MfDecodeStepOutcome,
        MfDecoderAsyncEventState, MfDecoderBackendKind, MfDecoderCandidate,
        MfDecoderWorkerDisposition, classify_mf_decode_error_with_history, nv12_to_bgra8,
    };
    use crate::render::DecodedFrameSurface;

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
                warn!(error = %err, "MFShutdown returned error during decoder teardown");
            }
            if self.com_initialized {
                // SAFETY: Paired with `CoInitializeEx` on this same worker thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct EnumeratedActivate {
        candidate: MfDecoderCandidate,
        activate: IMFActivate,
    }

    fn codec_subtype_guid(codec: VideoCodec) -> Result<GUID> {
        match codec {
            VideoCodec::AV1 => Ok(MFVideoFormat_AV1),
            VideoCodec::H264 => Ok(MFVideoFormat_H264),
            other => bail!("unsupported Media Foundation video decoder codec: {other:?}"),
        }
    }

    fn read_friendly_name(activate: &IMFActivate) -> String {
        // SAFETY: `activate` is a valid COM `IMFActivate` pointer; `GetStringLength` queries the
        // UTF-16 character count for `MFT_FRIENDLY_NAME_Attribute`.
        let Ok(len) = (unsafe { activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }) else {
            return "MediaFoundation Decoder MFT".to_string();
        };
        let mut buf = vec![0u16; (len as usize).saturating_add(1)];
        // SAFETY: `buf` is allocated with `len + 1` UTF-16 code units for the NUL-terminated string.
        if unsafe { activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) }.is_err() {
            return "MediaFoundation Decoder MFT".to_string();
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..nul])
    }

    fn enumerate_mfts(
        codec: VideoCodec,
        backend: MfDecoderBackendKind,
    ) -> Result<Vec<EnumeratedActivate>> {
        let subtype = codec_subtype_guid(codec)?;
        let input_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let flags = match backend {
            MfDecoderBackendKind::Hardware => MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            MfDecoderBackendKind::Software => {
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
            }
        };

        let mut pp_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;

        // SAFETY: `MFTEnumEx` writes a COM-allocated array of `count` `IMFActivate` interface
        // pointers into `pp_activates`, which we take ownership of and free via `CoTaskMemFree`.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input_type),
                None,
                &mut pp_activates,
                &mut count,
            )
        }
        .with_context(|| format!("MFTEnumEx failed for decoder {codec:?} ({backend:?})"))?;

        let mut results = Vec::with_capacity(count as usize);
        if !pp_activates.is_null() {
            for idx in 0..(count as usize) {
                // SAFETY: `pp_activates` points to `count` initialized `Option<IMFActivate>` slots
                // allocated by `MFTEnumEx`; each slot is read once to transfer COM refcount ownership.
                let slot = unsafe { std::ptr::read(pp_activates.add(idx)) };
                if let Some(activate) = slot {
                    let name = read_friendly_name(&activate);
                    results.push(EnumeratedActivate {
                        candidate: MfDecoderCandidate {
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
            let has_hw = enumerate_mfts(codec, MfDecoderBackendKind::Hardware)
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            let has_sw = !has_hw
                && enumerate_mfts(codec, MfDecoderBackendKind::Software)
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

    #[inline]
    fn unpack_u64(packed: u64) -> (u32, u32) {
        ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
    }

    fn select_nv12_output_type(
        transform: &IMFTransform,
        output_stream_id: u32,
    ) -> Result<IMFMediaType> {
        let mut idx = 0u32;
        loop {
            // SAFETY: Enumerating available output media types on a configured `IMFTransform`.
            match unsafe { transform.GetOutputAvailableType(output_stream_id, idx) } {
                Ok(media_type) => {
                    // SAFETY: `media_type` is a valid `IMFMediaType` returned by `GetOutputAvailableType`.
                    if let Ok(subtype) = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }
                        && subtype == MFVideoFormat_NV12
                    {
                        // SAFETY: Applying the NV12 output media type to `transform`.
                        unsafe { transform.SetOutputType(output_stream_id, &media_type, 0) }
                            .context("SetOutputType(NV12) failed on decoder MFT")?;
                        return Ok(media_type);
                    }
                    idx = idx.saturating_add(1);
                }
                Err(err) if err.code() == MF_E_NO_MORE_TYPES => {
                    bail!("Media Foundation decoder MFT does not expose an NV12 output type");
                }
                Err(err) => {
                    return Err(anyhow!("GetOutputAvailableType failed: {err}"));
                }
            }
        }
    }

    fn read_output_geometry(
        transform: &IMFTransform,
        output_stream_id: u32,
        fallback_width: u32,
        fallback_height: u32,
    ) -> (u32, u32, u32) {
        // SAFETY: Querying the current output media type on a configured `IMFTransform`.
        let Ok(media_type) = (unsafe { transform.GetOutputCurrentType(output_stream_id) }) else {
            return (fallback_width, fallback_height, fallback_width);
        };
        // SAFETY: Reading `MF_MT_FRAME_SIZE` attribute from valid `IMFMediaType`.
        let (width, height) = match unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) } {
            Ok(packed) => {
                let (w, h) = unpack_u64(packed);
                if w >= 2 && h >= 2 {
                    (w, h)
                } else {
                    (fallback_width, fallback_height)
                }
            }
            Err(_) => (fallback_width, fallback_height),
        };
        // SAFETY: Reading `MF_MT_DEFAULT_STRIDE` attribute from valid `IMFMediaType`.
        let stride = match unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
            Ok(raw) => {
                let signed = raw as i32;
                if signed > 0 {
                    (signed as u32).max(width)
                } else {
                    width
                }
            }
            Err(_) => width,
        };
        (width, height, stride)
    }

    struct ActivateShutdownGuard {
        activate: IMFActivate,
        armed: bool,
    }

    impl Drop for ActivateShutdownGuard {
        fn drop(&mut self) {
            if self.armed {
                // SAFETY: `self.activate` successfully activated a decoder MFT via
                // `ActivateObject` and all COM interfaces (`event_gen`, `transform`) have already
                // been released before this guard drops.
                unsafe {
                    let _ = self.activate.ShutdownObject();
                }
            }
        }
    }

    enum PullDecodeOutputResult {
        Produced(DecodedFrameSurface),
        StreamChange,
        NeedMoreInput,
    }

    struct ActiveDecoderMft {
        event_gen: Option<IMFMediaEventGenerator>,
        transform: IMFTransform,
        // Must remain the LAST COM field so `event_gen` and `transform` drop strictly before
        // `ActivateShutdownGuard::drop` calls `IMFActivate::ShutdownObject()`.
        _activate_guard: ActivateShutdownGuard,
        is_async: bool,
        event_state: MfDecoderAsyncEventState,
        pending_outputs: VecDeque<DecodedFrameSurface>,
        backend: MfDecoderBackendKind,
        name: String,
        input_stream_id: u32,
        output_stream_id: u32,
        width: u32,
        height: u32,
        stride: u32,
    }

    impl ActiveDecoderMft {
        fn open(
            codec: VideoCodec,
            width: u32,
            height: u32,
            prefer_hardware: bool,
            allow_hardware: bool,
        ) -> Result<Self> {
            let order = if allow_hardware && prefer_hardware {
                [
                    MfDecoderBackendKind::Hardware,
                    MfDecoderBackendKind::Software,
                ]
            } else {
                [
                    MfDecoderBackendKind::Software,
                    MfDecoderBackendKind::Hardware,
                ]
            };

            let mut last_err = anyhow!("no Media Foundation decoder MFT available for {codec:?}");

            for backend in order {
                if backend == MfDecoderBackendKind::Hardware && !allow_hardware {
                    continue;
                }
                let activates = match enumerate_mfts(codec, backend) {
                    Ok(list) => list,
                    Err(err) => {
                        last_err = err;
                        continue;
                    }
                };
                for item in activates {
                    match Self::activate_and_configure(item, codec, width, height) {
                        Ok(active) => {
                            info!(
                                codec = ?codec,
                                backend = ?active.backend,
                                mft = %active.name,
                                is_async = active.is_async,
                                width = active.width,
                                height = active.height,
                                "Activated Windows Media Foundation decoder MFT"
                            );
                            return Ok(active);
                        }
                        Err(err) => {
                            debug!(
                                codec = ?codec,
                                backend = ?backend,
                                error = %err,
                                "Skipping Media Foundation decoder MFT candidate"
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
            codec: VideoCodec,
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
                                "async decoder MFT {} does not implement IMFMediaEventGenerator",
                                item.candidate.name
                            )
                        })?,
                )
            } else {
                None
            };

            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let low_latency = VARIANT::from(true);
                // SAFETY: `api` is a valid `ICodecAPI` queried from `transform`; `low_latency`
                // lives across the synchronous `SetValue` call.
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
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

            let subtype = codec_subtype_guid(codec)?;
            let init_w = width.max(2) & !1;
            let init_h = height.max(2) & !1;

            // SAFETY: Media Foundation is initialized on this thread.
            let in_type = unsafe { MFCreateMediaType() }.context("MFCreateMediaType failed")?;
            // SAFETY: Setting compressed video input media type attributes on `in_type`.
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
                in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(init_w, init_h))?;
                transform.SetInputType(input_stream_id, &in_type, 0)?;
            }

            let _ = select_nv12_output_type(&transform, output_stream_id)?;
            let (out_w, out_h, out_stride) =
                read_output_geometry(&transform, output_stream_id, init_w, init_h);

            // SAFETY: `transform` has both input and output media types configured.
            unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }

            Ok(Self {
                event_gen,
                transform,
                _activate_guard: activate_guard,
                is_async,
                event_state: MfDecoderAsyncEventState::default(),
                pending_outputs: VecDeque::new(),
                backend: item.candidate.backend,
                name: item.candidate.name,
                input_stream_id,
                output_stream_id,
                width: out_w,
                height: out_h,
                stride: out_stride,
            })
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
                            .context(
                                "Media Foundation async decoder event reported error status",
                            )?;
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
                .ok_or_else(|| anyhow!("async decoder MFT missing IMFMediaEventGenerator"))?;
            // SAFETY: `event_gen` is a valid `IMFMediaEventGenerator` on this MTA thread.
            let event =
                unsafe { event_gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default()) }
                    .context("IMFMediaEventGenerator::GetEvent failed")?;
            // SAFETY: `event` is a valid `IMFMediaEvent` returned by `GetEvent`.
            unsafe { event.GetStatus() }
                .context("IMFMediaEvent::GetStatus failed")?
                .ok()
                .context("Media Foundation async decoder event reported error status")?;
            // SAFETY: Querying event type on a valid `IMFMediaEvent`.
            let event_type = unsafe { event.GetType() }.context("IMFMediaEvent::GetType failed")?;
            self.event_state.record_event(event_type);
            Ok(())
        }

        fn wait_for_async_input_slot(&mut self, frame: &VideoFrameMessage) -> Result<()> {
            self.drain_async_events_no_wait()?;
            for _ in 0..MAX_MF_ASYNC_EVENT_POLLS {
                if self.event_state.consume_need_input() {
                    return Ok(());
                }
                if self.event_state.consume_have_output() {
                    match self.pull_output_once(frame)? {
                        PullDecodeOutputResult::Produced(surface) => {
                            self.pending_outputs.push_back(surface);
                        }
                        PullDecodeOutputResult::StreamChange
                        | PullDecodeOutputResult::NeedMoreInput => {}
                    }
                    self.drain_async_events_no_wait()?;
                    continue;
                }
                self.wait_next_async_event()?;
                self.drain_async_events_no_wait()?;
            }
            bail!(
                "Media Foundation async decoder MFT exceeded {MAX_MF_ASYNC_EVENT_POLLS} event polls waiting for METransformNeedInput"
            )
        }

        fn decode_frame(&mut self, frame: &VideoFrameMessage) -> Result<MfDecodeStepOutcome> {
            if self.is_async {
                self.wait_for_async_input_slot(frame)?;
            }

            let payload_len = u32::try_from(frame.payload.len())
                .context("compressed frame payload exceeds u32 Media Foundation buffer limit")?;
            let pts_hns = i64::try_from(frame.timestamp_us.saturating_mul(10)).unwrap_or(0);

            // SAFETY: Creating an `IMFSample` and `IMFMediaBuffer` while Media Foundation is active.
            let sample = unsafe { MFCreateSample() }.context("MFCreateSample failed")?;
            // SAFETY: Allocating a contiguous memory buffer of `payload_len` bytes.
            let buffer = unsafe { MFCreateMemoryBuffer(payload_len) }
                .context("MFCreateMemoryBuffer failed")?;
            {
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                // SAFETY: `Lock` returns a writable pointer to at least `payload_len` bytes;
                // paired unconditionally with `Unlock` below.
                unsafe { buffer.Lock(&mut dst_ptr, None, None) }
                    .context("IMFMediaBuffer::Lock failed")?;
                if dst_ptr.is_null() {
                    // SAFETY: Unlocking buffer locked above.
                    let _ = unsafe { buffer.Unlock() };
                    bail!("IMFMediaBuffer::Lock returned null pointer");
                }
                // SAFETY: `dst_ptr` points to `frame.payload.len()` writable bytes inside `buffer`,
                // non-overlapping with `frame.payload`.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        frame.payload.as_ptr(),
                        dst_ptr,
                        frame.payload.len(),
                    );
                }
                // SAFETY: Paired with `Lock` above.
                unsafe { buffer.Unlock() }.context("IMFMediaBuffer::Unlock failed")?;
            }
            // SAFETY: Setting populated byte length and attaching buffer + timestamp to `sample`.
            unsafe {
                buffer.SetCurrentLength(payload_len)?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(pts_hns)?;
                self.transform
                    .ProcessInput(self.input_stream_id, &sample, 0)?;
            }

            if self.is_async {
                self.pull_output_async(frame)
            } else {
                self.pull_output_sync(frame)
            }
        }

        fn pull_output_once(
            &mut self,
            frame: &VideoFrameMessage,
        ) -> Result<PullDecodeOutputResult> {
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
                let min_nv12 = self
                    .stride
                    .max(self.width)
                    .saturating_mul(self.height.saturating_mul(3) / 2);
                let alloc_size = stream_info.cbSize.max(min_nv12).max(65_536);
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
                        .ok_or_else(|| anyhow!("MFT decoder ProcessOutput returned no sample"))?;
                    let nv12 = extract_sample_bytes(&sample)?;
                    let bgra = nv12_to_bgra8(&nv12, self.width, self.height, self.stride)?;
                    Ok(PullDecodeOutputResult::Produced(DecodedFrameSurface {
                        frame_index: frame.frame_id,
                        width: self.width,
                        height: self.height,
                        format: PixelFormat::Bgra8,
                        data: bgra,
                        timestamp_us: frame.timestamp_us,
                    }))
                }
                Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let _ = select_nv12_output_type(&self.transform, self.output_stream_id)?;
                    let (w, h, s) = read_output_geometry(
                        &self.transform,
                        self.output_stream_id,
                        frame.width.max(2) & !1,
                        frame.height.max(2) & !1,
                    );
                    self.width = w;
                    self.height = h;
                    self.stride = s;
                    Ok(PullDecodeOutputResult::StreamChange)
                }
                Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    Ok(PullDecodeOutputResult::NeedMoreInput)
                }
                Err(err) => Err(anyhow!("IMFTransform::ProcessOutput failed: {err}")),
            }
        }

        fn pull_output_sync(&mut self, frame: &VideoFrameMessage) -> Result<MfDecodeStepOutcome> {
            for _attempt in 0..4 {
                match self.pull_output_once(frame)? {
                    PullDecodeOutputResult::Produced(surface) => {
                        return Ok(MfDecodeStepOutcome::Produced(surface));
                    }
                    PullDecodeOutputResult::StreamChange => continue,
                    PullDecodeOutputResult::NeedMoreInput => {
                        return Ok(MfDecodeStepOutcome::NeedMoreInput);
                    }
                }
            }

            bail!("Media Foundation decoder MFT exceeded stream-change renegotiation attempts")
        }

        fn pull_output_async(&mut self, frame: &VideoFrameMessage) -> Result<MfDecodeStepOutcome> {
            if let Some(surface) = self.pending_outputs.pop_front() {
                return Ok(MfDecodeStepOutcome::Produced(surface));
            }

            self.drain_async_events_no_wait()?;
            for _ in 0..MAX_MF_ASYNC_EVENT_POLLS {
                if self.event_state.consume_have_output() {
                    match self.pull_output_once(frame)? {
                        PullDecodeOutputResult::Produced(surface) => {
                            return Ok(MfDecodeStepOutcome::Produced(surface));
                        }
                        PullDecodeOutputResult::StreamChange => {
                            self.drain_async_events_no_wait()?;
                            continue;
                        }
                        PullDecodeOutputResult::NeedMoreInput => {
                            return Ok(MfDecodeStepOutcome::NeedMoreInput);
                        }
                    }
                }
                if self.event_state.pending_need_input > 0 {
                    return Ok(MfDecodeStepOutcome::NeedMoreInput);
                }
                self.wait_next_async_event()?;
                self.drain_async_events_no_wait()?;
            }

            bail!(
                "Media Foundation async decoder MFT exceeded {MAX_MF_ASYNC_EVENT_POLLS} event polls waiting for output"
            )
        }
    }

    impl Drop for ActiveDecoderMft {
        fn drop(&mut self) {
            // SAFETY: Flushing and ending stream before Rust drops `event_gen`, `transform`,
            // and finally `_activate_guard` (`IMFActivate::ShutdownObject`).
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
    }

    fn extract_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>> {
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
        Ok(payload)
    }

    enum WorkerCmd {
        Decode {
            frame: VideoFrameMessage,
            reply: mpsc::Sender<Result<(Option<DecodedFrameSurface>, MfDecoderBackendKind)>>,
        },
        Shutdown,
    }

    pub struct MfDecoderWorkerHandle {
        tx: mpsc::Sender<WorkerCmd>,
        join: Option<JoinHandle<()>>,
    }

    impl MfDecoderWorkerHandle {
        pub fn spawn(
            codec: VideoCodec,
            prefer_hardware: bool,
        ) -> Result<(Self, MfDecoderBackendKind)> {
            let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
            let (init_tx, init_rx) = mpsc::channel::<Result<MfDecoderBackendKind>>();

            let join = thread::Builder::new()
                .name("perigee-mf-decoder".to_string())
                .spawn(move || worker_main(codec, prefer_hardware, init_tx, cmd_rx))
                .context("failed to spawn Media Foundation decoder worker thread")?;

            let backend = init_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation decoder worker exited during init"))??;

            Ok((
                Self {
                    tx: cmd_tx,
                    join: Some(join),
                },
                backend,
            ))
        }

        pub fn decode_optional(
            &self,
            frame: VideoFrameMessage,
        ) -> Result<(Option<DecodedFrameSurface>, MfDecoderBackendKind)> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(WorkerCmd::Decode {
                    frame,
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("Media Foundation decoder worker channel closed"))?;
            reply_rx
                .recv()
                .map_err(|_| anyhow!("Media Foundation decoder worker dropped decode reply"))?
        }

        pub fn shutdown(mut self) {
            let _ = self.tx.send(WorkerCmd::Shutdown);
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }

    fn worker_main(
        codec: VideoCodec,
        prefer_hardware: bool,
        init_tx: mpsc::Sender<Result<MfDecoderBackendKind>>,
        cmd_rx: mpsc::Receiver<WorkerCmd>,
    ) {
        let _com_mf_guard = match ComMfGuard::init() {
            Ok(guard) => guard,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        let mut active =
            match ActiveDecoderMft::open(codec, 64, 64, prefer_hardware, prefer_hardware) {
                Ok(mft) => Some(mft),
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };
        let mut allow_hardware = active
            .as_ref()
            .is_some_and(|m| m.backend == MfDecoderBackendKind::Hardware);
        let initial_backend = active
            .as_ref()
            .map(|m| m.backend)
            .unwrap_or(MfDecoderBackendKind::Software);
        let _ = init_tx.send(Ok(initial_backend));

        let mut has_decoded_frame = false;
        let mut saw_keyframe_since_open = false;

        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Decode { frame, reply } => {
                    let result = decode_on_worker(
                        codec,
                        prefer_hardware,
                        &mut active,
                        &mut allow_hardware,
                        &mut has_decoded_frame,
                        &mut saw_keyframe_since_open,
                        &frame,
                    );
                    let _ = reply.send(result);
                }
                WorkerCmd::Shutdown => break,
            }
        }

        // Explicitly drop ActiveDecoderMft before `_com_mf_guard` runs `MFShutdown` + `CoUninitialize`.
        drop(active);
    }

    fn decode_on_worker(
        codec: VideoCodec,
        prefer_hardware: bool,
        active: &mut Option<ActiveDecoderMft>,
        allow_hardware: &mut bool,
        has_decoded_frame: &mut bool,
        saw_keyframe_since_open: &mut bool,
        frame: &VideoFrameMessage,
    ) -> Result<(Option<DecodedFrameSurface>, MfDecoderBackendKind)> {
        if active.is_none() {
            let init_w = frame.width.max(2) & !1;
            let init_h = frame.height.max(2) & !1;
            *active = Some(ActiveDecoderMft::open(
                codec,
                init_w,
                init_h,
                prefer_hardware,
                *allow_hardware,
            )?);
            *saw_keyframe_since_open = false;
        }

        if frame.is_keyframe {
            *saw_keyframe_since_open = true;
        }

        let active_is_hardware = active
            .as_ref()
            .is_some_and(|m| m.backend == MfDecoderBackendKind::Hardware);
        let attempt = active
            .as_mut()
            .ok_or_else(|| anyhow!("Media Foundation decoder MFT not initialized"))?
            .decode_frame(frame);

        match attempt {
            Ok(MfDecodeStepOutcome::Produced(surface)) => {
                *has_decoded_frame = true;
                let backend = active
                    .as_ref()
                    .map(|m| m.backend)
                    .unwrap_or(MfDecoderBackendKind::Software);
                Ok((Some(surface), backend))
            }
            Ok(MfDecodeStepOutcome::NeedMoreInput) => {
                let backend = active
                    .as_ref()
                    .map(|m| m.backend)
                    .unwrap_or(MfDecoderBackendKind::Software);
                Ok((None, backend))
            }
            Err(err) => {
                match classify_mf_decode_error_with_history(
                    *allow_hardware,
                    *has_decoded_frame,
                    frame.is_keyframe,
                    *saw_keyframe_since_open,
                    active_is_hardware,
                    false,
                ) {
                    MfDecoderWorkerDisposition::KeepActive => Err(err),
                    MfDecoderWorkerDisposition::FallbackToSoftware => {
                        warn!(
                            codec = ?codec,
                            error = %err,
                            "Hardware Media Foundation decoder MFT failed on first keyframe; falling back to software MFT"
                        );
                        *allow_hardware = false;
                        *active = None;
                        *saw_keyframe_since_open = false;
                        let init_w = frame.width.max(2) & !1;
                        let init_h = frame.height.max(2) & !1;
                        let mut sw_mft =
                            ActiveDecoderMft::open(codec, init_w, init_h, false, false)?;
                        *saw_keyframe_since_open = frame.is_keyframe;
                        let outcome = sw_mft.decode_frame(frame)?;
                        let backend = sw_mft.backend;
                        *active = Some(sw_mft);
                        match outcome {
                            MfDecodeStepOutcome::Produced(surface) => {
                                *has_decoded_frame = true;
                                Ok((Some(surface), backend))
                            }
                            MfDecodeStepOutcome::NeedMoreInput => Ok((None, backend)),
                        }
                    }
                    MfDecoderWorkerDisposition::DisableHardwareAndReset => {
                        warn!(
                            codec = ?codec,
                            error = %err,
                            "Hardware Media Foundation decoder MFT failed after buffering initial keyframe; disabling hardware for subsequent software fallback"
                        );
                        *allow_hardware = false;
                        *active = None;
                        *saw_keyframe_since_open = false;
                        Err(err)
                    }
                    MfDecoderWorkerDisposition::ResetActive => {
                        *active = None;
                        *saw_keyframe_since_open = false;
                        Err(err)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: fn() = || {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MediaFoundationVideoDecoder>();
    };

    #[test]
    fn test_nv12_to_bgra8_converts_strided_planes_and_validates_bounds() {
        // 1. Tightly packed 2x2 white (Y=235, U=128, V=128) -> BGRA [255, 255, 255, 255].
        let white_nv12 = vec![
            235, 235, // Y row 0
            235, 235, // Y row 1
            128, 128, // UV row 0
        ];
        let white_bgra =
            nv12_to_bgra8(&white_nv12, 2, 2, 2).expect("2x2 white NV12 should convert");
        assert_eq!(white_bgra.len(), 2 * 2 * 4);
        for px in white_bgra.as_chunks::<4>().0 {
            assert_eq!(px, &[255, 255, 255, 0xFF]);
        }

        // 2. Tightly packed 2x2 black (Y=16, U=128, V=128) -> BGRA [0, 0, 0, 255].
        let black_nv12 = vec![
            16, 16, // Y row 0
            16, 16, // Y row 1
            128, 128, // UV row 0
        ];
        let black_bgra =
            nv12_to_bgra8(&black_nv12, 2, 2, 2).expect("2x2 black NV12 should convert");
        assert_eq!(black_bgra.len(), 2 * 2 * 4);
        for px in black_bgra.as_chunks::<4>().0 {
            assert_eq!(px, &[0, 0, 0, 0xFF]);
        }

        // 3. Strided 4x2 (stride = 6): left 2x2 white, right 2x2 black, garbage in padding bytes.
        let strided_nv12 = vec![
            235, 235, 16, 16, 0xAA, 0xBB, // Y row 0 + 2 pad bytes
            235, 235, 16, 16, 0xCC, 0xDD, // Y row 1 + 2 pad bytes
            128, 128, 128, 128, 0xEE, 0xFF, // UV row 0 + 2 pad bytes
        ];
        let strided_bgra =
            nv12_to_bgra8(&strided_nv12, 4, 2, 6).expect("strided 4x2 NV12 should convert");
        assert_eq!(strided_bgra.len(), 4 * 2 * 4);
        for row in 0..2 {
            for col in 0..4 {
                let offset = (row * 4 + col) * 4;
                let expected = if col < 2 {
                    [255, 255, 255, 0xFF]
                } else {
                    [0, 0, 0, 0xFF]
                };
                assert_eq!(&strided_bgra[offset..offset + 4], &expected);
            }
        }

        // 4. Rejects zero, odd, undersized stride, and truncated buffers.
        assert!(nv12_to_bgra8(&white_nv12, 0, 2, 2).is_err());
        assert!(nv12_to_bgra8(&white_nv12, 2, 0, 2).is_err());
        assert!(nv12_to_bgra8(&white_nv12, 3, 2, 4).is_err());
        assert!(nv12_to_bgra8(&white_nv12, 2, 3, 2).is_err());
        assert!(nv12_to_bgra8(&strided_nv12, 4, 2, 2).is_err());
        assert!(nv12_to_bgra8(&white_nv12[..5], 2, 2, 2).is_err());
    }

    #[test]
    fn test_select_mf_decoder_candidate_prefers_hw_with_sw_fallback() {
        let candidates = vec![
            MfDecoderCandidate {
                name: "Software H264 Decoder MFT".to_string(),
                codec: VideoCodec::H264,
                backend: MfDecoderBackendKind::Software,
            },
            MfDecoderCandidate {
                name: "Hardware H264 Decoder MFT".to_string(),
                codec: VideoCodec::H264,
                backend: MfDecoderBackendKind::Hardware,
            },
            MfDecoderCandidate {
                name: "Software AV1 Decoder MFT".to_string(),
                codec: VideoCodec::AV1,
                backend: MfDecoderBackendKind::Software,
            },
        ];

        // Prefer hardware when available.
        let h264_hw = select_mf_decoder_candidate(&candidates, VideoCodec::H264, true)
            .expect("H.264 HW candidate should be selected");
        assert_eq!(h264_hw.backend, MfDecoderBackendKind::Hardware);
        assert_eq!(h264_hw.name, "Hardware H264 Decoder MFT");

        // Prefer software when prefer_hardware == false.
        let h264_sw = select_mf_decoder_candidate(&candidates, VideoCodec::H264, false)
            .expect("H.264 SW candidate should be selected");
        assert_eq!(h264_sw.backend, MfDecoderBackendKind::Software);
        assert_eq!(h264_sw.name, "Software H264 Decoder MFT");

        // Fall back to software when no hardware candidate exists for AV1.
        let av1_sw = select_mf_decoder_candidate(&candidates, VideoCodec::AV1, true)
            .expect("AV1 SW fallback candidate should be selected");
        assert_eq!(av1_sw.backend, MfDecoderBackendKind::Software);
        assert_eq!(av1_sw.name, "Software AV1 Decoder MFT");

        // Absent codec returns None.
        assert!(select_mf_decoder_candidate(&candidates, VideoCodec::H265, true).is_none());
        assert!(select_mf_decoder_candidate(&[], VideoCodec::AV1, true).is_none());

        // Unsupported codecs are rejected on all platforms.
        assert!(MediaFoundationVideoDecoder::new(VideoCodec::RawBgra, true).is_err());
        assert!(MediaFoundationVideoDecoder::new(VideoCodec::H265, true).is_err());

        #[cfg(not(target_os = "windows"))]
        {
            assert!(available_mf_decoder_codecs().is_empty());
            assert!(MediaFoundationVideoDecoder::new(VideoCodec::AV1, true).is_err());
            assert!(MediaFoundationVideoDecoder::new(VideoCodec::H264, true).is_err());
        }
    }

    #[test]
    fn test_mf_decoder_async_event_state_tracks_events_and_drain() {
        let mut state = MfDecoderAsyncEventState::default();
        assert_eq!(state.pending_need_input, 0);
        assert_eq!(state.pending_have_output, 0);
        assert!(!state.drain_complete);
        assert!(!state.consume_need_input());
        assert!(!state.consume_have_output());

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
    fn test_mf_decode_error_disposition_preserves_active_on_need_more_input() {
        // Buffering (`is_need_more_input == true`) always preserves the active MFT, even on
        // the first hardware keyframe.
        assert_eq!(
            classify_mf_decode_error(true, false, true, true, true),
            MfDecoderWorkerDisposition::KeepActive
        );
        assert_eq!(
            classify_mf_decode_error(true, true, false, true, true),
            MfDecoderWorkerDisposition::KeepActive
        );
        assert_eq!(
            classify_mf_decode_error(false, false, true, false, true),
            MfDecoderWorkerDisposition::KeepActive
        );

        // First-keyframe hardware fault falls back to software.
        assert_eq!(
            classify_mf_decode_error(true, false, true, true, false),
            MfDecoderWorkerDisposition::FallbackToSoftware
        );

        // Post-first-frame, non-keyframe, hardware-disallowed, or software faults reset active.
        assert_eq!(
            classify_mf_decode_error(true, true, true, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_decode_error(true, false, false, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_decode_error(false, false, true, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_decode_error(true, false, true, false, false),
            MfDecoderWorkerDisposition::ResetActive
        );
    }

    #[test]
    fn test_mf_decode_error_with_history_disables_hardware_after_buffered_keyframe() {
        // Hardware MFT buffered keyframe 1 (NeedMoreInput -> saw_keyframe_since_open == true)
        // and then failed on delta frame 2 -> disable hardware and reset so LossReport keyframe
        // opens software cleanly.
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, false, true, true, false),
            MfDecoderWorkerDisposition::DisableHardwareAndReset
        );

        // Failing directly on a keyframe immediately falls back to software regardless of history.
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, true, true, true, false),
            MfDecoderWorkerDisposition::FallbackToSoftware
        );
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, true, false, true, false),
            MfDecoderWorkerDisposition::FallbackToSoftware
        );

        // Orphaned delta frame before any keyframe was submitted does not disable hardware.
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, false, false, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );

        // Once a frame has already been decoded successfully, hardware is not blamed on errors.
        assert_eq!(
            classify_mf_decode_error_with_history(true, true, false, true, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_decode_error_with_history(true, true, true, true, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );

        // Software MFT or disallowed hardware resets active.
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, false, true, false, false),
            MfDecoderWorkerDisposition::ResetActive
        );
        assert_eq!(
            classify_mf_decode_error_with_history(false, false, false, true, true, false),
            MfDecoderWorkerDisposition::ResetActive
        );

        // NeedMoreInput always preserves active.
        assert_eq!(
            classify_mf_decode_error_with_history(true, false, false, true, true, true),
            MfDecoderWorkerDisposition::KeepActive
        );
    }
}
