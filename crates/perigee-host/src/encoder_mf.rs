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
        #[cfg(target_os = "windows")]
        {
            let guard = self
                .worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Media Foundation worker mutex poisoned"))?;
            let worker = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Media Foundation encoder worker has stopped"))?;
            let (msg, active_backend) = worker.encode(frame.clone(), force_keyframe)?;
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
    use std::mem::ManuallyDrop;
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use anyhow::{Context, Result, anyhow, bail};
    use tracing::{debug, info, warn};
    use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
        IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
        MFSTARTUP_NOSOCKET, MFSampleExtension_CleanPoint, MFShutdown, MFStartup,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
        MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1,
        MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
        eAVEncCommonRateControlMode_CBR,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{GUID, Interface};

    use perigee_protocol::{PixelFormat, VideoCodec, VideoFrameMessage};

    use super::{MfBackendKind, MfEncoderCandidate};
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

    struct ActiveMft {
        transform: IMFTransform,
        activate: IMFActivate,
        codec_api: Option<ICodecAPI>,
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
            // SAFETY: `item.activate` is a valid `IMFActivate` from `MFTEnumEx`.
            let transform: IMFTransform = unsafe { item.activate.ActivateObject() }
                .with_context(|| format!("ActivateObject failed for {}", item.candidate.name))?;

            // Unlock asynchronous MFTs when required by Media Foundation.
            // SAFETY: `transform` is a valid activated `IMFTransform`.
            if let Ok(attrs) = unsafe { transform.GetAttributes() } {
                // SAFETY: `attrs` is a valid `IMFAttributes` interface on `transform`.
                if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                    // SAFETY: Unlocking an async MFT per Media Foundation contract.
                    let _ = unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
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
                }
            }

            // SAFETY: `transform` has both input and output media types configured.
            unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }

            Ok(Self {
                transform,
                activate: item.activate,
                codec_api,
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

        fn encode_nv12(
            &mut self,
            nv12: &[u8],
            target_fps: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool)> {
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

            self.pull_output(force_keyframe)
        }

        fn pull_output(&mut self, requested_keyframe: bool) -> Result<(Vec<u8>, bool)> {
            for _attempt in 0..4 {
                // SAFETY: Querying output stream flags/size on a configured `IMFTransform`.
                let stream_info =
                    unsafe { self.transform.GetOutputStreamInfo(self.output_stream_id) }
                        .context("IMFTransform::GetOutputStreamInfo failed")?;
                let provides_samples = (stream_info.dwFlags
                    & ((MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32))
                    != 0;

                let prealloc_sample = if provides_samples {
                    None
                } else {
                    let alloc_size = stream_info
                        .cbSize
                        .max(self.width.saturating_mul(self.height).saturating_mul(2))
                        .max(65_536);
                    // SAFETY: Creating output sample + memory buffer owned by `MFT_OUTPUT_DATA_BUFFER`.
                    let out_sample =
                        unsafe { MFCreateSample() }.context("MFCreateSample failed")?;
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
                let produced_sample = ManuallyDrop::into_inner(out_buffers[0].pSample);
                let _events = ManuallyDrop::into_inner(out_buffers[0].pEvents);

                match res {
                    Ok(()) => {
                        let sample = produced_sample
                            .ok_or_else(|| anyhow!("MFT ProcessOutput returned no sample"))?;
                        return extract_sample_payload(&sample, requested_keyframe);
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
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
                        continue;
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        bail!(
                            "Media Foundation encoder MFT requires more input frames before emitting output"
                        );
                    }
                    Err(err) => {
                        return Err(anyhow!("IMFTransform::ProcessOutput failed: {err}"));
                    }
                }
            }

            bail!("Media Foundation encoder MFT exceeded stream-change renegotiation attempts")
        }
    }

    impl Drop for ActiveMft {
        fn drop(&mut self) {
            // SAFETY: Flushing and ending stream before releasing `IMFTransform` and calling
            // `IMFActivate::ShutdownObject`.
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = self.activate.ShutdownObject();
            }
        }
    }

    fn extract_sample_payload(
        sample: &IMFSample,
        fallback_keyframe: bool,
    ) -> Result<(Vec<u8>, bool)> {
        // SAFETY: `sample` is a valid `IMFSample` returned by `ProcessOutput`.
        let is_keyframe = match unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) } {
            Ok(val) => val != 0,
            Err(_) => fallback_keyframe,
        };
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
            reply: mpsc::Sender<Result<(VideoFrameMessage, MfBackendKind)>>,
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

        pub fn encode(
            &self,
            frame: CapturedFrame,
            force_keyframe: bool,
        ) -> Result<(VideoFrameMessage, MfBackendKind)> {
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

    fn worker_main(
        mut config: EncoderConfig,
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
        let mut active =
            match ActiveMft::open(&config, init_w, init_h, config.enable_hardware_accel) {
                Ok(mft) => Some(mft),
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };
        let mut allow_hardware = active
            .as_ref()
            .map(|m| m.backend == MfBackendKind::Hardware)
            .unwrap_or(false);
        let initial_backend = active
            .as_ref()
            .map(|m| m.backend)
            .unwrap_or(MfBackendKind::Software);
        let _ = init_tx.send(Ok(initial_backend));

        let mut frame_counter: u64 = 0;

        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Encode {
                    frame,
                    force_keyframe,
                    reply,
                } => {
                    let result = encode_on_worker(
                        &mut config,
                        &mut active,
                        &mut allow_hardware,
                        &mut frame_counter,
                        &frame,
                        force_keyframe,
                    );
                    let _ = reply.send(result);
                }
                WorkerCmd::UpdateBitrate { kbps, reply } => {
                    config.target_bitrate_kbps = kbps;
                    if let Some(mft) = &active {
                        mft.set_bitrate(kbps);
                    }
                    let _ = reply.send(Ok(()));
                }
                WorkerCmd::UpdateFramerate { fps, reply } => {
                    config.target_fps = fps;
                    let _ = reply.send(Ok(()));
                }
                WorkerCmd::Shutdown => break,
            }
        }

        // Explicitly drop ActiveMft before `_com_mf_guard` runs `MFShutdown` + `CoUninitialize`.
        drop(active);
    }

    fn encode_on_worker(
        config: &mut EncoderConfig,
        active: &mut Option<ActiveMft>,
        allow_hardware: &mut bool,
        frame_counter: &mut u64,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<(VideoFrameMessage, MfBackendKind)> {
        let nv12 = bgra_or_rgba_to_nv12(frame)?;
        let next_frame_number = *frame_counter + 1;
        let keyframe_interval = u64::from(config.keyframe_interval.max(1));
        let need_keyframe = next_frame_number == 1
            || force_keyframe
            || next_frame_number.is_multiple_of(keyframe_interval);

        let needs_reopen = match active.as_ref() {
            Some(mft) => mft.width != frame.width || mft.height != frame.height,
            None => true,
        };
        if needs_reopen {
            *active = None;
            *active = Some(ActiveMft::open(
                config,
                frame.width,
                frame.height,
                *allow_hardware,
            )?);
        }

        let encode_attempt = active
            .as_mut()
            .ok_or_else(|| anyhow!("Media Foundation MFT not initialized"))?
            .encode_nv12(&nv12, config.target_fps, need_keyframe);

        let (payload, is_keyframe, backend) = match encode_attempt {
            Ok((payload, is_keyframe)) => {
                let backend = active
                    .as_ref()
                    .map(|m| m.backend)
                    .unwrap_or(MfBackendKind::Software);
                (payload, is_keyframe || need_keyframe, backend)
            }
            Err(err)
                if *allow_hardware
                    && active
                        .as_ref()
                        .is_some_and(|m| m.backend == MfBackendKind::Hardware) =>
            {
                warn!(
                    codec = ?config.codec,
                    error = %err,
                    "Hardware Media Foundation MFT failed; falling back to software MFT"
                );
                *allow_hardware = false;
                *active = None;
                let mut sw_mft = ActiveMft::open(config, frame.width, frame.height, false)?;
                let (payload, is_keyframe) = sw_mft.encode_nv12(&nv12, config.target_fps, true)?;
                let backend = sw_mft.backend;
                *active = Some(sw_mft);
                (payload, is_keyframe || need_keyframe, backend)
            }
            Err(err) => {
                *active = None;
                return Err(err);
            }
        };

        *frame_counter = next_frame_number;

        Ok((
            VideoFrameMessage {
                frame_id: *frame_counter,
                monitor_id: frame.display_id,
                timestamp_us: frame.timestamp_us,
                codec: config.codec,
                is_keyframe,
                width: frame.width,
                height: frame.height,
                stride: frame.width,
                format: PixelFormat::NV12,
                payload,
            },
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
        assert!(select_mf_encoder_candidate(&candidates, VideoCodec::H265, true).is_none());
        assert!(select_mf_encoder_candidate(&[], VideoCodec::AV1, true).is_none());

        // Unsupported codecs are rejected unconditionally on all platforms.
        let raw_err = MediaFoundationVideoEncoder::new(EncoderConfig {
            codec: VideoCodec::RawBgra,
            ..EncoderConfig::default()
        });
        assert!(raw_err.is_err(), "RawBgra must be rejected");

        let h265_err = MediaFoundationVideoEncoder::new(EncoderConfig {
            codec: VideoCodec::H265,
            ..EncoderConfig::default()
        });
        assert!(h265_err.is_err(), "H265 must be rejected");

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
}
