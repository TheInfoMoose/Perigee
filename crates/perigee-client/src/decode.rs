//! Client video decoders, including GStreamer-backed AV1/H.264 decoding on Linux
//! (`vaav1dec`/`vah264dec` hardware VA-API preferred, `av1dec` and `openh264dec`/`avdec_h264`
//! software fallback), Windows Media Foundation HW/SW MFT decoding (`decode_mf`), and
//! zero-overhead `RawBgra` passthrough.

#[cfg(target_os = "linux")]
use std::sync::OnceLock;

use anyhow::Result;
#[cfg(not(target_os = "windows"))]
use anyhow::bail;
#[cfg(target_os = "linux")]
use anyhow::{Context, anyhow};
#[cfg(target_os = "linux")]
use gstreamer as gst;
#[cfg(target_os = "linux")]
use gstreamer::prelude::*;
#[cfg(target_os = "linux")]
use gstreamer_app as gst_app;
#[cfg(target_os = "linux")]
use gstreamer_video as gst_video;
#[cfg(target_os = "linux")]
use gstreamer_video::VideoFrameExt;
#[cfg(target_os = "linux")]
use perigee_protocol::PixelFormat;
use perigee_protocol::{VideoCodec, VideoFrameMessage};
#[cfg(target_os = "linux")]
use tracing::{debug, info, warn};

#[cfg(target_os = "windows")]
use crate::decode_mf::{MediaFoundationVideoDecoder, available_mf_decoder_codecs};
use crate::render::DecodedFrameSurface;

#[cfg(target_os = "linux")]
const PULL_SAMPLE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(2);
#[cfg(target_os = "linux")]
const OPTIONAL_INITIAL_KEYFRAME_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(500);
#[cfg(target_os = "linux")]
const OPTIONAL_PULL_SAMPLE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(150);
#[cfg(target_os = "linux")]
const APPSINK_MAX_BUFFERS: u32 = 2;

/// Maximum consecutive non-error empty `appsink` pulls tolerated by `GstreamerVideoDecoder::decode_optional`
/// before tearing down the pipeline and reporting a stall (triggering `ControlMessage::LossReport`).
pub const MAX_GST_CONSECUTIVE_BUFFERED_FRAMES: u32 = 6;

/// Decision returned by [`GstDecodeBufferingState::on_non_error_timeout`] when `appsink` yields
/// no sample within the optional pull window and the GStreamer bus reports no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GstDecodeBufferingAction {
    /// Keep the active pipeline alive (`h264parse` SPS/PPS and decoder DPB intact) and return `Ok(None)`.
    BufferKeepPipeline,
    /// Consecutive empty pulls exceeded `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES`: tear down the
    /// pipeline, preserve the current decoder element (e.g., post-decode `vah264dec`/`vaav1dec`
    /// or pre-keyframe orphan frames), and return `Err` so `ClientSessionPipeline` sends `LossReport`.
    TearDownAndReportStall,
    /// Consecutive empty pulls exceeded `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` before any frame
    /// decoded on a hardware decoder after receiving a keyframe: tear down and switch to software.
    TearDownAndFallbackToSoftware,
}

/// Tracks bounded non-error buffering state and pre-decode keyframe history across
/// `GstreamerVideoDecoder::decode_optional` calls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GstDecodeBufferingState {
    consecutive_buffered_frames: u32,
    saw_keyframe_since_open: bool,
}

impl GstDecodeBufferingState {
    /// Creates a new buffering state with zero buffered frames and no keyframe seen yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of consecutive non-error empty `appsink` pulls since the last decoded
    /// frame or pipeline reset.
    pub fn consecutive_buffered_frames(&self) -> u32 {
        self.consecutive_buffered_frames
    }

    /// Returns whether at least one keyframe has been submitted since the current pipeline opened.
    pub fn saw_keyframe_since_open(&self) -> bool {
        self.saw_keyframe_since_open
    }

    /// Resets buffering counters and keyframe history after pipeline teardown.
    pub fn on_pipeline_reset(&mut self) {
        self.consecutive_buffered_frames = 0;
        self.saw_keyframe_since_open = false;
    }

    /// Clears the consecutive buffered frame counter after a decoded sample is produced.
    pub fn on_frame_decoded(&mut self) {
        self.consecutive_buffered_frames = 0;
    }

    /// Records an incoming frame's keyframe flag before decode.
    pub fn on_input_frame(&mut self, is_keyframe: bool) {
        if is_keyframe {
            self.saw_keyframe_since_open = true;
        }
    }

    /// Advances the consecutive non-error timeout counter and returns the bounded recovery action.
    pub fn on_non_error_timeout(
        &mut self,
        is_hardware_decoder: bool,
        has_decoded_frame: bool,
        is_keyframe: bool,
    ) -> GstDecodeBufferingAction {
        if is_keyframe {
            self.saw_keyframe_since_open = true;
        }
        self.consecutive_buffered_frames = self.consecutive_buffered_frames.saturating_add(1);
        if self.consecutive_buffered_frames <= MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            return GstDecodeBufferingAction::BufferKeepPipeline;
        }
        let should_fallback =
            is_hardware_decoder && !has_decoded_frame && self.saw_keyframe_since_open;
        self.on_pipeline_reset();
        if should_fallback {
            GstDecodeBufferingAction::TearDownAndFallbackToSoftware
        } else {
            GstDecodeBufferingAction::TearDownAndReportStall
        }
    }
}

#[cfg(target_os = "linux")]
static GST_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn ensure_gst_init() -> Result<()> {
    match GST_INIT.get_or_init(|| gst::init().map_err(|err| err.to_string())) {
        Ok(()) => Ok(()),
        Err(err) => bail!("failed to initialize GStreamer: {err}"),
    }
}

/// Decodes incoming protocol [`VideoFrameMessage`] frames into CPU-accessible [`DecodedFrameSurface`] buffers.
pub trait VideoDecoder: Send {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface>;

    /// Decodes a video frame, returning `Ok(None)` when the underlying decoder is buffering
    /// initial input frames (e.g., Windows Media Foundation `MF_E_TRANSFORM_NEED_MORE_INPUT`)
    /// without treating the buffering state as a fatal decode error.
    fn decode_optional(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> Result<Option<DecodedFrameSurface>> {
        self.decode(frame).map(Some)
    }
}

#[cfg(target_os = "linux")]
struct ActiveDecoderPipeline {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
}

#[cfg(target_os = "linux")]
impl ActiveDecoderPipeline {
    fn shutdown(&self) {
        if let Err(err) = self.appsrc.end_of_stream() {
            debug!(
                error = ?err,
                "GStreamer AV1 decoder appsrc end_of_stream returned error during shutdown"
            );
        }
        if let Err(err) = self.pipeline.set_state(gst::State::Null) {
            warn!(
                error = %err,
                "failed to transition GStreamer AV1 decoder pipeline to Null"
            );
        }
    }
}

#[cfg(target_os = "linux")]
enum DecodeError {
    Pipeline(anyhow::Error),
    TimeoutOrInput(anyhow::Error),
}

#[cfg(target_os = "linux")]
impl DecodeError {
    fn is_pipeline_error(&self) -> bool {
        matches!(self, Self::Pipeline(_))
    }

    fn as_anyhow(&self) -> &anyhow::Error {
        match self {
            Self::Pipeline(err) | Self::TimeoutOrInput(err) => err,
        }
    }

    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Pipeline(err) | Self::TimeoutOrInput(err) => err,
        }
    }
}

#[cfg(target_os = "linux")]
fn is_hardware_decoder_element(element_name: &str) -> bool {
    matches!(element_name, "vaav1dec" | "vah264dec")
}

#[cfg(target_os = "linux")]
fn hardware_decoder_element(codec: VideoCodec) -> Result<&'static str> {
    match codec {
        VideoCodec::AV1 => Ok("vaav1dec"),
        VideoCodec::H264 => Ok("vah264dec"),
        other => bail!("unsupported codec for GstreamerVideoDecoder: {other:?}"),
    }
}

#[cfg(target_os = "linux")]
fn select_software_decoder_element(codec: VideoCodec) -> Result<&'static str> {
    match codec {
        VideoCodec::AV1 => Ok("av1dec"),
        VideoCodec::H264 => {
            if gst::ElementFactory::find("openh264dec").is_some() {
                Ok("openh264dec")
            } else if gst::ElementFactory::find("avdec_h264").is_some() {
                Ok("avdec_h264")
            } else {
                bail!("no GStreamer software H.264 decoder found (tried openh264dec, avdec_h264)")
            }
        }
        other => bail!("unsupported codec for GstreamerVideoDecoder: {other:?}"),
    }
}

#[cfg(target_os = "linux")]
fn should_fallback_to_software(
    element_name: &str,
    has_decoded_frame: bool,
    is_keyframe: bool,
    is_pipeline_error: bool,
) -> bool {
    is_hardware_decoder_element(element_name)
        && !has_decoded_frame
        && is_keyframe
        && is_pipeline_error
}

#[cfg(target_os = "linux")]
enum SoftwareFallbackProbeOutcome {
    DecodedCurrent(DecodedFrameSurface),
    SwitchedViaCachedKeyframe,
}

/// Live AV1 / H.264 decoder backed by GStreamer (`vaav1dec`/`vah264dec` hardware VA-API when
/// available and enabled, with automatic software fallback to `av1dec` or
/// `openh264dec`/`avdec_h264`), outputting `PixelFormat::Rgba8`.
#[cfg(target_os = "linux")]
pub struct GstreamerVideoDecoder {
    codec: VideoCodec,
    element_name: &'static str,
    active: Option<ActiveDecoderPipeline>,
    has_decoded_frame: bool,
    buffering: GstDecodeBufferingState,
    pending_initial_keyframe: Option<VideoFrameMessage>,
}

#[cfg(target_os = "linux")]
impl GstreamerVideoDecoder {
    /// Creates a new GStreamer video decoder for `VideoCodec::AV1` or `VideoCodec::H264`,
    /// initializing GStreamer and building the decode pipeline.
    pub fn new(codec: VideoCodec, prefer_hardware: bool) -> Result<Self> {
        ensure_gst_init()?;
        if !matches!(codec, VideoCodec::AV1 | VideoCodec::H264) {
            bail!("GstreamerVideoDecoder only supports AV1 and H264, got {codec:?}");
        }
        let hw_element = hardware_decoder_element(codec)?;
        let mut element_name = if prefer_hardware && gst::ElementFactory::find(hw_element).is_some()
        {
            hw_element
        } else {
            select_software_decoder_element(codec)?
        };
        let active = match Self::build_pipeline(codec, element_name) {
            Ok(active) => active,
            Err(err) if is_hardware_decoder_element(element_name) => {
                let sw_element = select_software_decoder_element(codec)?;
                warn!(
                    codec = ?codec,
                    from = element_name,
                    to = sw_element,
                    error = %err,
                    "Hardware GStreamer decoder pipeline failed to build; falling back to software"
                );
                element_name = sw_element;
                Self::build_pipeline(codec, element_name)?
            }
            Err(err) => return Err(err),
        };
        info!(
            codec = ?codec,
            element = element_name,
            "Initialized GstreamerVideoDecoder"
        );
        Ok(Self {
            codec,
            element_name,
            active: Some(active),
            has_decoded_frame: false,
            buffering: GstDecodeBufferingState::new(),
            pending_initial_keyframe: None,
        })
    }

    /// Returns the video codec configured for this decoder.
    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Returns the GStreamer decoder element name selected for this instance.
    pub fn active_element_name(&self) -> &'static str {
        self.element_name
    }

    fn tear_down_pipeline(&mut self) {
        if let Some(active) = self.active.take() {
            active.shutdown();
        }
        self.buffering.on_pipeline_reset();
        self.pending_initial_keyframe = None;
    }

    fn try_software_fallback_probe(
        &mut self,
        current_frame: &VideoFrameMessage,
        cached_keyframe: Option<&VideoFrameMessage>,
        reason: &anyhow::Error,
        timeout: gst::ClockTime,
    ) -> Option<SoftwareFallbackProbeOutcome> {
        let mut candidates: Vec<(&VideoFrameMessage, bool)> = Vec::with_capacity(2);
        if current_frame.is_keyframe {
            candidates.push((current_frame, true));
        }
        if let Some(cached) = cached_keyframe
            && cached.is_keyframe
            && !candidates.iter().any(|(existing, _)| {
                existing.frame_id == cached.frame_id && existing.payload == cached.payload
            })
        {
            candidates.push((cached, false));
        }

        for (candidate, is_current) in candidates {
            let Ok(mut sw_decoder) = Self::new(self.codec, false) else {
                return None;
            };
            if let Ok(surface) = sw_decoder.decode_once_with_timeout(candidate, timeout, true) {
                warn!(
                    codec = ?self.codec,
                    from = self.element_name,
                    to = sw_decoder.element_name,
                    error = %reason,
                    "Hardware GStreamer decoder failed or stalled on initial keyframe; falling back to software"
                );
                self.tear_down_pipeline();
                sw_decoder.has_decoded_frame = true;
                sw_decoder.buffering.on_frame_decoded();
                sw_decoder.pending_initial_keyframe = None;
                *self = sw_decoder;
                return Some(if is_current {
                    SoftwareFallbackProbeOutcome::DecodedCurrent(surface)
                } else {
                    SoftwareFallbackProbeOutcome::SwitchedViaCachedKeyframe
                });
            }
        }
        None
    }

    fn fallback_to_software(&mut self, reason: &anyhow::Error) -> Result<()> {
        let sw_element = select_software_decoder_element(self.codec)?;
        warn!(
            codec = ?self.codec,
            from = self.element_name,
            to = sw_element,
            error = %reason,
            "Hardware GStreamer decoder failed at runtime; falling back to software"
        );
        self.tear_down_pipeline();
        self.element_name = sw_element;
        Ok(())
    }

    fn build_pipeline(
        codec: VideoCodec,
        element_name: &'static str,
    ) -> Result<ActiveDecoderPipeline> {
        let pipeline = gst::Pipeline::new();

        let (src_caps, parser_name) = match codec {
            VideoCodec::AV1 => (
                gst::Caps::builder("video/x-av1")
                    .field("stream-format", "obu-stream")
                    .field("alignment", "tu")
                    .build(),
                "av1parse",
            ),
            VideoCodec::H264 => (
                gst::Caps::builder("video/x-h264")
                    .field("stream-format", "byte-stream")
                    .field("alignment", "au")
                    .build(),
                "h264parse",
            ),
            other => bail!("unsupported codec for GstreamerVideoDecoder: {other:?}"),
        };

        let appsrc = gst_app::AppSrc::builder()
            .name("perigee-vid-dec-src")
            .is_live(true)
            .format(gst::Format::Time)
            .build();
        appsrc.set_caps(Some(&src_caps));

        let parser = gst::ElementFactory::make(parser_name)
            .name("perigee-vid-dec-parse")
            .build()
            .with_context(|| format!("failed to create GStreamer element `{parser_name}`"))?;

        let decoder = gst::ElementFactory::make(element_name)
            .name("perigee-vid-dec")
            .build()
            .with_context(|| format!("failed to create GStreamer decoder `{element_name}`"))?;
        if is_hardware_decoder_element(element_name)
            && decoder.find_property("max-errors").is_some()
        {
            decoder.set_property("max-errors", 1i32);
        }
        if element_name == "vah264dec" && decoder.find_property("compliance").is_some() {
            decoder.set_property_from_str("compliance", "flexible");
        }
        if element_name == "avdec_h264" && decoder.find_property("max-threads").is_some() {
            decoder.set_property("max-threads", 1i32);
        }

        let videoconvert = gst::ElementFactory::make("videoconvert")
            .name("perigee-vid-dec-convert")
            .build()
            .context("failed to create GStreamer element `videoconvert`")?;

        let sink_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .build();
        let appsink = gst_app::AppSink::builder()
            .name("perigee-vid-dec-sink")
            .caps(&sink_caps)
            .max_buffers(APPSINK_MAX_BUFFERS)
            .sync(false)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &parser,
                &decoder,
                &videoconvert,
                appsink.upcast_ref(),
            ])
            .context("failed to add elements to GStreamer decoder pipeline")?;

        gst::Element::link_many([
            appsrc.upcast_ref(),
            &parser,
            &decoder,
            &videoconvert,
            appsink.upcast_ref(),
        ])
        .context("failed to link GStreamer decoder pipeline")?;

        pipeline
            .set_state(gst::State::Playing)
            .context("failed to transition GStreamer decoder pipeline to Playing")?;

        debug!(
            codec = ?codec,
            element = element_name,
            "Built GStreamer decoder pipeline"
        );

        Ok(ActiveDecoderPipeline {
            pipeline,
            appsrc,
            appsink,
        })
    }

    fn ensure_pipeline(&mut self) -> Result<&ActiveDecoderPipeline> {
        if self.active.is_none() {
            let built = match Self::build_pipeline(self.codec, self.element_name) {
                Ok(built) => built,
                Err(err) if is_hardware_decoder_element(self.element_name) => {
                    self.fallback_to_software(&err)?;
                    Self::build_pipeline(self.codec, self.element_name)?
                }
                Err(err) => return Err(err),
            };
            self.active = Some(built);
        }
        self.active
            .as_ref()
            .ok_or_else(|| anyhow!("GStreamer decoder pipeline was not initialized"))
    }

    fn decode_once(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> std::result::Result<DecodedFrameSurface, DecodeError> {
        self.decode_once_with_timeout(frame, PULL_SAMPLE_TIMEOUT, true)
    }

    fn decode_once_with_timeout(
        &mut self,
        frame: &VideoFrameMessage,
        timeout: gst::ClockTime,
        tear_down_on_timeout: bool,
    ) -> std::result::Result<DecodedFrameSurface, DecodeError> {
        let mut gst_buf = gst::Buffer::with_size(frame.payload.len())
            .context("failed to allocate GStreamer buffer for compressed frame")
            .map_err(DecodeError::Pipeline)?;
        {
            let buf_mut = gst_buf
                .get_mut()
                .ok_or_else(|| anyhow!("newly allocated GStreamer buffer is not writable"))
                .map_err(DecodeError::Pipeline)?;
            buf_mut.set_pts(gst::ClockTime::from_useconds(frame.timestamp_us));
            buf_mut.set_flags(gst::BufferFlags::MARKER);
            let mut mapped = buf_mut
                .map_writable()
                .context("failed to map GStreamer buffer writable")
                .map_err(DecodeError::Pipeline)?;
            mapped.as_mut_slice().copy_from_slice(&frame.payload);
        }

        let push_result = {
            let active = self.ensure_pipeline().map_err(DecodeError::Pipeline)?;
            active.appsrc.push_buffer(gst_buf)
        };
        if let Err(err) = push_result {
            self.tear_down_pipeline();
            return Err(DecodeError::Pipeline(anyhow!(
                "failed to push {:?} frame to GStreamer appsrc: {err:?}",
                self.codec
            )));
        }

        let sample = {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| anyhow!("GStreamer decoder pipeline missing after push"))
                .map_err(DecodeError::Pipeline)?;
            match active.appsink.try_pull_sample(timeout) {
                Some(mut sample) => {
                    for _ in 0..APPSINK_MAX_BUFFERS {
                        match active.appsink.try_pull_sample(gst::ClockTime::ZERO) {
                            Some(newer) => sample = newer,
                            None => break,
                        }
                    }
                    Ok(sample)
                }
                None => {
                    if let Some(bus_err) = poll_bus_error(&active.pipeline) {
                        Err(DecodeError::Pipeline(anyhow!(
                            "GStreamer {:?} decoder pipeline error: {bus_err}",
                            self.codec
                        )))
                    } else {
                        Err(DecodeError::TimeoutOrInput(anyhow!(
                            "timed out waiting for decoded RGBA frame from GStreamer appsink after {}ms",
                            timeout.mseconds()
                        )))
                    }
                }
            }
        };

        let sample = match sample {
            Ok(sample) => sample,
            Err(err) => {
                if err.is_pipeline_error() || tear_down_on_timeout {
                    self.tear_down_pipeline();
                }
                return Err(err);
            }
        };

        match extract_rgba_surface(frame, &sample) {
            Ok(surface) => Ok(surface),
            Err(err) => {
                self.tear_down_pipeline();
                Err(DecodeError::Pipeline(err))
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for GstreamerVideoDecoder {
    fn drop(&mut self) {
        self.tear_down_pipeline();
    }
}

#[cfg(target_os = "linux")]
impl VideoDecoder for GstreamerVideoDecoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        if frame.codec != self.codec {
            bail!(
                "GstreamerVideoDecoder configured for {:?}, got {:?}",
                self.codec,
                frame.codec
            );
        }
        if frame.payload.is_empty() {
            bail!("cannot decode empty {:?} frame payload", frame.codec);
        }

        match self.decode_once(frame) {
            Ok(surface) => {
                self.has_decoded_frame = true;
                self.pending_initial_keyframe = None;
                self.buffering.on_frame_decoded();
                Ok(surface)
            }
            Err(err)
                if should_fallback_to_software(
                    self.element_name,
                    self.has_decoded_frame,
                    frame.is_keyframe,
                    err.is_pipeline_error(),
                ) =>
            {
                match self.try_software_fallback_probe(
                    frame,
                    None,
                    err.as_anyhow(),
                    PULL_SAMPLE_TIMEOUT,
                ) {
                    Some(SoftwareFallbackProbeOutcome::DecodedCurrent(surface)) => {
                        return Ok(surface);
                    }
                    Some(SoftwareFallbackProbeOutcome::SwitchedViaCachedKeyframe) => {
                        return Err(anyhow!(
                            "Hardware {:?} decoder fell back to software ({}) using cached initial keyframe; requesting fresh keyframe to resynchronize DPB",
                            self.codec,
                            self.element_name,
                        ));
                    }
                    None => {}
                }
                Err(err.into_anyhow())
            }
            Err(err)
                if is_hardware_decoder_element(self.element_name)
                    && !self.has_decoded_frame
                    && frame.is_keyframe =>
            {
                match self.try_software_fallback_probe(
                    frame,
                    None,
                    err.as_anyhow(),
                    PULL_SAMPLE_TIMEOUT,
                ) {
                    Some(SoftwareFallbackProbeOutcome::DecodedCurrent(surface)) => {
                        return Ok(surface);
                    }
                    Some(SoftwareFallbackProbeOutcome::SwitchedViaCachedKeyframe) => {
                        return Err(anyhow!(
                            "Hardware {:?} decoder fell back to software ({}) using cached initial keyframe; requesting fresh keyframe to resynchronize DPB",
                            self.codec,
                            self.element_name,
                        ));
                    }
                    None => {}
                }
                Err(err.into_anyhow())
            }
            Err(err) => Err(err.into_anyhow()),
        }
    }

    fn decode_optional(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> Result<Option<DecodedFrameSurface>> {
        if frame.codec != self.codec {
            bail!(
                "GstreamerVideoDecoder configured for {:?}, got {:?}",
                self.codec,
                frame.codec
            );
        }
        if frame.payload.is_empty() {
            bail!("cannot decode empty {:?} frame payload", frame.codec);
        }

        let had_keyframe_before = frame.is_keyframe || self.buffering.saw_keyframe_since_open();
        let cached_keyframe = if !self.has_decoded_frame {
            if frame.is_keyframe {
                Some(frame.clone())
            } else {
                self.pending_initial_keyframe.take()
            }
        } else {
            None
        };
        let timeout = if !self.has_decoded_frame
            && frame.is_keyframe
            && self.buffering.consecutive_buffered_frames() == 0
        {
            OPTIONAL_INITIAL_KEYFRAME_TIMEOUT
        } else {
            OPTIONAL_PULL_SAMPLE_TIMEOUT
        };
        self.buffering.on_input_frame(frame.is_keyframe);

        match self.decode_once_with_timeout(frame, timeout, false) {
            Ok(surface) => {
                self.has_decoded_frame = true;
                self.pending_initial_keyframe = None;
                self.buffering.on_frame_decoded();
                Ok(Some(surface))
            }
            Err(DecodeError::TimeoutOrInput(err)) => {
                match self.buffering.on_non_error_timeout(
                    is_hardware_decoder_element(self.element_name),
                    self.has_decoded_frame,
                    frame.is_keyframe,
                ) {
                    GstDecodeBufferingAction::BufferKeepPipeline => {
                        self.pending_initial_keyframe = cached_keyframe;
                        debug!(
                            codec = ?self.codec,
                            element = self.element_name,
                            frame_id = frame.frame_id,
                            buffered_frames = self.buffering.consecutive_buffered_frames(),
                            "GStreamer decoder buffered frame without error; keeping pipeline alive"
                        );
                        Ok(None)
                    }
                    GstDecodeBufferingAction::TearDownAndReportStall => {
                        self.tear_down_pipeline();
                        Err(anyhow!(
                            "GStreamer {:?} decoder appsink timed out / stalled after exceeding {} consecutive buffered frames: {err}",
                            self.codec,
                            MAX_GST_CONSECUTIVE_BUFFERED_FRAMES
                        ))
                    }
                    GstDecodeBufferingAction::TearDownAndFallbackToSoftware => {
                        let stall_err = anyhow!(
                            "GStreamer {:?} decoder appsink timed out / stalled after exceeding {} consecutive buffered frames: {err}",
                            self.codec,
                            MAX_GST_CONSECUTIVE_BUFFERED_FRAMES
                        );
                        match self.try_software_fallback_probe(
                            frame,
                            cached_keyframe.as_ref(),
                            &stall_err,
                            OPTIONAL_INITIAL_KEYFRAME_TIMEOUT,
                        ) {
                            Some(SoftwareFallbackProbeOutcome::DecodedCurrent(surface)) => {
                                return Ok(Some(surface));
                            }
                            Some(SoftwareFallbackProbeOutcome::SwitchedViaCachedKeyframe) => {
                                return Err(anyhow!(
                                    "Hardware {:?} decoder fell back to software ({}) using cached initial keyframe after stall; requesting fresh keyframe to resynchronize DPB",
                                    self.codec,
                                    self.element_name,
                                ));
                            }
                            None => {}
                        }
                        self.tear_down_pipeline();
                        Err(stall_err)
                    }
                }
            }
            Err(DecodeError::Pipeline(err)) => {
                if is_hardware_decoder_element(self.element_name)
                    && !self.has_decoded_frame
                    && had_keyframe_before
                {
                    match self.try_software_fallback_probe(
                        frame,
                        cached_keyframe.as_ref(),
                        &err,
                        OPTIONAL_INITIAL_KEYFRAME_TIMEOUT,
                    ) {
                        Some(SoftwareFallbackProbeOutcome::DecodedCurrent(surface)) => {
                            return Ok(Some(surface));
                        }
                        Some(SoftwareFallbackProbeOutcome::SwitchedViaCachedKeyframe) => {
                            return Err(anyhow!(
                                "Hardware {:?} decoder fell back to software ({}) using cached initial keyframe after pipeline error; requesting fresh keyframe to resynchronize DPB",
                                self.codec,
                                self.element_name,
                            ));
                        }
                        None => {}
                    }
                }
                Err(err)
            }
        }
    }
}

/// Live AV1 decoder backed by GStreamer (`vaav1dec` hardware VA-API when available and enabled,
/// with automatic software fallback to `av1dec`).
#[cfg(target_os = "linux")]
pub struct GstreamerAv1Decoder {
    inner: GstreamerVideoDecoder,
}

#[cfg(target_os = "linux")]
impl GstreamerAv1Decoder {
    /// Creates a new GStreamer AV1 decoder, initializing GStreamer and building the decode pipeline.
    pub fn new(prefer_hardware: bool) -> Result<Self> {
        Ok(Self {
            inner: GstreamerVideoDecoder::new(VideoCodec::AV1, prefer_hardware)?,
        })
    }

    /// Returns the GStreamer decoder element name selected for this instance (`"vaav1dec"` or `"av1dec"`).
    pub fn active_element_name(&self) -> &'static str {
        self.inner.active_element_name()
    }
}

#[cfg(target_os = "linux")]
fn extract_rgba_surface(
    frame: &VideoFrameMessage,
    sample: &gst::Sample,
) -> Result<DecodedFrameSurface> {
    let caps = sample
        .caps()
        .ok_or_else(|| anyhow!("GStreamer appsink sample missing caps"))?;
    let video_info =
        gst_video::VideoInfo::from_caps(caps).context("failed to parse decoded RGBA video caps")?;
    let buffer = sample
        .buffer()
        .ok_or_else(|| anyhow!("GStreamer appsink sample missing buffer"))?;
    let video_frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &video_info)
        .map_err(|_| anyhow!("failed to map decoded RGBA video frame readable"))?;

    let width = video_frame.width();
    let height = video_frame.height();
    if width == 0 || height == 0 {
        bail!("decoded RGBA frame has invalid dimensions {width}x{height}");
    }

    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| anyhow!("decoded frame width {width} overflows RGBA stride"))?;
    let packed_len = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow!("decoded frame size {width}x{height} overflows buffer size"))?;

    let raw_stride = video_frame.plane_stride()[0];
    if raw_stride < 0 {
        bail!("decoded RGBA frame has negative stride {raw_stride}");
    }
    let stride = raw_stride as usize;
    if stride < row_bytes {
        bail!("decoded RGBA frame stride {stride} is smaller than row width {row_bytes}");
    }

    let plane = video_frame
        .plane_data(0)
        .context("decoded RGBA video frame missing plane 0")?;

    let data = if stride == row_bytes {
        if plane.len() < packed_len {
            bail!(
                "decoded RGBA buffer length {} is smaller than required {packed_len} bytes",
                plane.len()
            );
        }
        plane[..packed_len].to_vec()
    } else {
        let required = stride
            .checked_mul((height as usize) - 1)
            .and_then(|v| v.checked_add(row_bytes))
            .ok_or_else(|| anyhow!("decoded RGBA strided buffer size overflow"))?;
        if plane.len() < required {
            bail!(
                "decoded RGBA strided buffer length {} is smaller than required {required} bytes",
                plane.len()
            );
        }
        let mut packed = Vec::with_capacity(packed_len);
        for row in 0..height as usize {
            let offset = row * stride;
            packed.extend_from_slice(&plane[offset..offset + row_bytes]);
        }
        packed
    };

    Ok(DecodedFrameSurface {
        frame_index: frame.frame_id,
        monitor_id: frame.monitor_id,
        width,
        height,
        format: PixelFormat::Rgba8,
        data,
        timestamp_us: frame.timestamp_us,
    })
}

#[cfg(target_os = "linux")]
impl VideoDecoder for GstreamerAv1Decoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        self.inner.decode(frame)
    }

    fn decode_optional(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> Result<Option<DecodedFrameSurface>> {
        self.inner.decode_optional(frame)
    }
}

/// Client-side multi-codec decoder that passes `VideoCodec::RawBgra` frames through without
/// decoder overhead and lazily initializes `VideoCodec::AV1` and `VideoCodec::H264` decoders
/// (Linux GStreamer VA-API/SW backend or Windows Media Foundation HW/SW MFT backend).
#[derive(Default)]
pub struct ClientVideoDecoder {
    #[cfg(target_os = "linux")]
    av1_decoder: Option<GstreamerVideoDecoder>,
    #[cfg(target_os = "linux")]
    h264_decoder: Option<GstreamerVideoDecoder>,
    #[cfg(target_os = "windows")]
    av1_decoder: Option<MediaFoundationVideoDecoder>,
    #[cfg(target_os = "windows")]
    h264_decoder: Option<MediaFoundationVideoDecoder>,
}

impl ClientVideoDecoder {
    /// Creates a new [`ClientVideoDecoder`] with lazy codec initialization.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the video codecs supported by [`ClientVideoDecoder`] on the current OS in priority
    /// order.
    pub fn supported_codecs() -> Vec<VideoCodec> {
        #[cfg(target_os = "linux")]
        {
            vec![VideoCodec::AV1, VideoCodec::H264, VideoCodec::RawBgra]
        }
        #[cfg(target_os = "windows")]
        {
            let mut codecs = available_mf_decoder_codecs();
            if !codecs.contains(&VideoCodec::RawBgra) {
                codecs.push(VideoCodec::RawBgra);
            }
            codecs
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            vec![VideoCodec::RawBgra]
        }
    }
}

impl VideoDecoder for ClientVideoDecoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        match frame.codec {
            VideoCodec::RawBgra => Ok(DecodedFrameSurface {
                frame_index: frame.frame_id,
                monitor_id: frame.monitor_id,
                width: frame.width,
                height: frame.height,
                format: frame.format,
                data: frame.payload.clone(),
                timestamp_us: frame.timestamp_us,
            }),
            #[cfg(target_os = "linux")]
            VideoCodec::AV1 => {
                let decoder = match self.av1_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .av1_decoder
                        .insert(GstreamerVideoDecoder::new(VideoCodec::AV1, true)?),
                };
                decoder.decode(frame)
            }
            #[cfg(target_os = "linux")]
            VideoCodec::H264 => {
                let decoder = match self.h264_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .h264_decoder
                        .insert(GstreamerVideoDecoder::new(VideoCodec::H264, true)?),
                };
                decoder.decode(frame)
            }
            #[cfg(target_os = "windows")]
            VideoCodec::AV1 => {
                let decoder = match self.av1_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .av1_decoder
                        .insert(MediaFoundationVideoDecoder::new(VideoCodec::AV1, true)?),
                };
                decoder.decode(frame)
            }
            #[cfg(target_os = "windows")]
            VideoCodec::H264 => {
                let decoder = match self.h264_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .h264_decoder
                        .insert(MediaFoundationVideoDecoder::new(VideoCodec::H264, true)?),
                };
                decoder.decode(frame)
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            VideoCodec::AV1 | VideoCodec::H264 => {
                bail!(
                    "{:?} decoding is only available on Linux (GStreamer) and Windows (Media Foundation)",
                    frame.codec
                )
            }
        }
    }

    fn decode_optional(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> Result<Option<DecodedFrameSurface>> {
        #[cfg(target_os = "linux")]
        match frame.codec {
            VideoCodec::AV1 => {
                let decoder = match self.av1_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .av1_decoder
                        .insert(GstreamerVideoDecoder::new(VideoCodec::AV1, true)?),
                };
                return decoder.decode_optional(frame);
            }
            VideoCodec::H264 => {
                let decoder = match self.h264_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .h264_decoder
                        .insert(GstreamerVideoDecoder::new(VideoCodec::H264, true)?),
                };
                return decoder.decode_optional(frame);
            }
            _ => {}
        }

        #[cfg(target_os = "windows")]
        match frame.codec {
            VideoCodec::AV1 => {
                let decoder = match self.av1_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .av1_decoder
                        .insert(MediaFoundationVideoDecoder::new(VideoCodec::AV1, true)?),
                };
                return decoder.decode_optional(frame);
            }
            VideoCodec::H264 => {
                let decoder = match self.h264_decoder.as_mut() {
                    Some(decoder) => decoder,
                    None => self
                        .h264_decoder
                        .insert(MediaFoundationVideoDecoder::new(VideoCodec::H264, true)?),
                };
                return decoder.decode_optional(frame);
            }
            _ => {}
        }

        self.decode(frame).map(Some)
    }
}

#[cfg(target_os = "linux")]
fn poll_bus_error(pipeline: &gst::Pipeline) -> Option<String> {
    let bus = pipeline.bus()?;
    while let Some(msg) = bus.pop() {
        if let gst::MessageView::Error(err) = msg.view() {
            return Some(format!("{} (debug: {:?})", err.error(), err.debug()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use perigee_protocol::PixelFormat;

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_av1_decoder_rejects_empty_and_wrong_codec() {
        let mut decoder =
            GstreamerAv1Decoder::new(false).expect("software av1dec should initialize");
        assert_eq!(decoder.active_element_name(), "av1dec");

        let empty_av1 = VideoFrameMessage {
            frame_id: 1,
            monitor_id: 1,
            timestamp_us: 1000,
            codec: VideoCodec::AV1,
            is_keyframe: true,
            width: 64,
            height: 64,
            stride: 64,
            format: PixelFormat::NV12,
            payload: Vec::new(),
        };
        assert!(decoder.decode(&empty_av1).is_err());

        let wrong_codec = VideoFrameMessage {
            frame_id: 2,
            monitor_id: 1,
            timestamp_us: 2000,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: 4,
            height: 4,
            stride: 16,
            format: PixelFormat::Bgra8,
            payload: vec![0xAA; 64],
        };
        assert!(decoder.decode(&wrong_codec).is_err());
    }

    #[test]
    fn test_client_video_decoder_passthrough_raw_bgra() {
        let mut decoder = ClientVideoDecoder::new();

        let raw_frame = VideoFrameMessage {
            frame_id: 7,
            monitor_id: 1,
            timestamp_us: 16_666,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: 4,
            height: 2,
            stride: 16,
            format: PixelFormat::Bgra8,
            payload: vec![0x55; 32],
        };
        let surface = decoder
            .decode(&raw_frame)
            .expect("RawBgra frame should pass through");
        assert_eq!(surface.frame_index, 7);
        assert_eq!(surface.width, 4);
        assert_eq!(surface.height, 2);
        assert_eq!(surface.format, PixelFormat::Bgra8);
        assert_eq!(surface.data, vec![0x55; 32]);
        assert_eq!(surface.timestamp_us, 16_666);
    }

    #[test]
    fn test_client_video_decoder_raw_bgra_and_unsupported_codecs() {
        let mut decoder = ClientVideoDecoder::new();

        let raw_payload = vec![0x3C; 4 * 4 * 4];
        let raw_frame = VideoFrameMessage {
            frame_id: 42,
            monitor_id: 1,
            timestamp_us: 16_666,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: 4,
            height: 4,
            stride: 16,
            format: PixelFormat::Bgra8,
            payload: raw_payload.clone(),
        };
        let surface = decoder
            .decode(&raw_frame)
            .expect("4x4 RawBgra frame should pass through");
        assert_eq!(surface.frame_index, 42);
        assert_eq!(surface.width, 4);
        assert_eq!(surface.height, 4);
        assert_eq!(surface.format, PixelFormat::Bgra8);
        assert_eq!(surface.data, raw_payload);
        assert_eq!(surface.timestamp_us, 16_666);

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let av1_frame = VideoFrameMessage {
                frame_id: 45,
                monitor_id: 1,
                timestamp_us: 66_666,
                codec: VideoCodec::AV1,
                is_keyframe: true,
                width: 64,
                height: 64,
                stride: 64,
                format: PixelFormat::NV12,
                payload: vec![0x12, 0x00, 0x0A],
            };
            let err = decoder
                .decode(&av1_frame)
                .expect_err("AV1 decoding should fail on unsupported platforms");
            let msg = err.to_string();
            assert!(
                msg.contains("Linux (GStreamer)") && msg.contains("Windows (Media Foundation)"),
                "unexpected AV1 error message: {msg}"
            );

            let h264_frame = VideoFrameMessage {
                frame_id: 46,
                monitor_id: 1,
                timestamp_us: 83_333,
                codec: VideoCodec::H264,
                is_keyframe: true,
                width: 64,
                height: 64,
                stride: 64,
                format: PixelFormat::NV12,
                payload: vec![0x00, 0x00, 0x00, 0x01, 0x67],
            };
            let h264_err = decoder
                .decode(&h264_frame)
                .expect_err("H264 decoding should fail on unsupported platforms");
            let h264_msg = h264_err.to_string();
            assert!(
                h264_msg.contains("Linux (GStreamer)")
                    && h264_msg.contains("Windows (Media Foundation)"),
                "unexpected H264 error message: {h264_msg}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_should_fallback_to_software_preserves_vaav1dec_on_corrupt_or_orphaned_frames() {
        assert!(should_fallback_to_software("vaav1dec", false, true, true));
        assert!(!should_fallback_to_software("vaav1dec", false, true, false));
        assert!(!should_fallback_to_software("vaav1dec", false, false, true));
        assert!(!should_fallback_to_software("vaav1dec", true, true, true));
        assert!(!should_fallback_to_software("av1dec", false, true, true));
    }

    #[cfg(target_os = "linux")]
    fn encode_synthetic_av1_keyframe(width: u32, height: u32) -> Vec<u8> {
        ensure_gst_init().expect("GStreamer should initialize for test AV1 encode");

        let pipeline = gst::Pipeline::new();
        let src_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(30, 1))
            .build();
        let appsrc = gst_app::AppSrc::builder()
            .name("test-av1-enc-src")
            .is_live(true)
            .format(gst::Format::Time)
            .build();
        appsrc.set_caps(Some(&src_caps));

        let videoconvert = gst::ElementFactory::make("videoconvert")
            .name("test-av1-enc-convert")
            .build()
            .expect("videoconvert should be available");
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .name("test-av1-enc-caps")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "I420")
                    .build(),
            )
            .build()
            .expect("capsfilter should be available");
        let encoder = gst::ElementFactory::make("av1enc")
            .name("test-av1-enc")
            .build()
            .expect("software av1enc should be available");
        if encoder.find_property("usage-profile").is_some() {
            encoder.set_property_from_str("usage-profile", "realtime");
        }
        if encoder.find_property("end-usage").is_some() {
            encoder.set_property_from_str("end-usage", "cbr");
        }
        if encoder.find_property("cpu-used").is_some() {
            encoder.set_property("cpu-used", 8i32);
        }
        if encoder.find_property("lag-in-frames").is_some() {
            encoder.set_property("lag-in-frames", 0u32);
        }

        let sink_caps = gst::Caps::builder("video/x-av1")
            .field("stream-format", "obu-stream")
            .field("alignment", "tu")
            .build();
        let appsink = gst_app::AppSink::builder()
            .name("test-av1-enc-sink")
            .caps(&sink_caps)
            .max_buffers(APPSINK_MAX_BUFFERS)
            .sync(false)
            .build();

        if let Ok(av1parse) = gst::ElementFactory::make("av1parse")
            .name("test-av1-enc-parse")
            .build()
        {
            pipeline
                .add_many([
                    appsrc.upcast_ref(),
                    &videoconvert,
                    &capsfilter,
                    &encoder,
                    &av1parse,
                    appsink.upcast_ref(),
                ])
                .expect("add elements to test AV1 encoder pipeline");
            gst::Element::link_many([
                appsrc.upcast_ref(),
                &videoconvert,
                &capsfilter,
                &encoder,
                &av1parse,
                appsink.upcast_ref(),
            ])
            .expect("link test AV1 encoder pipeline");
        } else {
            pipeline
                .add_many([
                    appsrc.upcast_ref(),
                    &videoconvert,
                    &capsfilter,
                    &encoder,
                    appsink.upcast_ref(),
                ])
                .expect("add elements to test AV1 encoder pipeline");
            gst::Element::link_many([
                appsrc.upcast_ref(),
                &videoconvert,
                &capsfilter,
                &encoder,
                appsink.upcast_ref(),
            ])
            .expect("link test AV1 encoder pipeline");
        }

        pipeline
            .set_state(gst::State::Playing)
            .expect("test AV1 encoder pipeline should enter Playing");

        let len = (width as usize) * (height as usize) * 4;
        let mut buf = gst::Buffer::with_size(len).expect("allocate test RGBA buffer");
        {
            let buf_mut = buf.get_mut().expect("new buffer is writable");
            buf_mut.set_pts(gst::ClockTime::from_nseconds(0));
            buf_mut.set_duration(gst::ClockTime::from_nseconds(33_333_333));
            let mut mapped = buf_mut.map_writable().expect("map test buffer writable");
            let dst = mapped.as_mut_slice();
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let offset = (y * width as usize + x) * 4;
                    dst[offset] = (x as u8).wrapping_mul(4);
                    dst[offset + 1] = (y as u8).wrapping_mul(4);
                    dst[offset + 2] = 0x80;
                    dst[offset + 3] = 0xFF;
                }
            }
        }

        appsrc
            .push_buffer(buf)
            .expect("push synthetic RGBA frame to test AV1 encoder");
        let sample = appsink
            .try_pull_sample(PULL_SAMPLE_TIMEOUT)
            .expect("pull encoded AV1 keyframe sample");
        let out_buf = sample.buffer().expect("encoded AV1 sample has buffer");
        let map = out_buf
            .map_readable()
            .expect("map encoded AV1 buffer readable");
        let payload = map.as_slice().to_vec();
        drop(map);

        appsrc
            .end_of_stream()
            .expect("test AV1 encoder appsrc end_of_stream should succeed");
        pipeline
            .set_state(gst::State::Null)
            .expect("test AV1 encoder pipeline should enter Null");

        assert!(
            !payload.is_empty(),
            "encoded AV1 keyframe must be non-empty"
        );
        payload
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_av1_decoder_decode_fallback_gating() {
        let payload = encode_synthetic_av1_keyframe(64, 64);
        let valid_keyframe = VideoFrameMessage {
            frame_id: 1,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::AV1,
            is_keyframe: true,
            width: 64,
            height: 64,
            stride: 64,
            format: PixelFormat::NV12,
            payload: payload.clone(),
        };
        let non_keyframe = VideoFrameMessage {
            frame_id: 2,
            is_keyframe: false,
            ..valid_keyframe.clone()
        };

        // 1. Valid AV1 keyframe decodes cleanly with software av1dec and marks has_decoded_frame.
        let mut decoder =
            GstreamerAv1Decoder::new(false).expect("software av1dec should initialize");
        let surface = decoder
            .decode(&valid_keyframe)
            .expect("valid AV1 keyframe should decode");
        assert_eq!(surface.width, 64);
        assert_eq!(surface.height, 64);
        assert!(decoder.inner.has_decoded_frame);

        // 2. Post-decode fault with vaav1dec preserves vaav1dec instead of falling back.
        decoder.inner.element_name = "vaav1dec";
        decoder
            .inner
            .active
            .as_ref()
            .expect("active pipeline should exist")
            .appsrc
            .end_of_stream()
            .expect("end_of_stream should succeed");
        assert!(
            decoder.decode(&valid_keyframe).is_err(),
            "faulted post-decode pipeline should return Err"
        );
        assert_eq!(decoder.active_element_name(), "vaav1dec");

        // 3. Fresh decoder (has_decoded_frame == false):
        let mut fresh =
            GstreamerAv1Decoder::new(false).expect("fresh software av1dec should initialize");
        fresh
            .inner
            .ensure_pipeline()
            .expect("fresh pipeline should be initialized");
        assert!(!fresh.inner.has_decoded_frame);

        // 3a. Pre-decode non-keyframe fault preserves vaav1dec.
        fresh.inner.element_name = "vaav1dec";
        fresh
            .inner
            .active
            .as_ref()
            .expect("active pipeline should exist")
            .appsrc
            .end_of_stream()
            .expect("end_of_stream should succeed");
        assert!(
            fresh.decode(&non_keyframe).is_err(),
            "faulted pre-decode non-keyframe should return Err"
        );
        assert_eq!(fresh.active_element_name(), "vaav1dec");
        assert!(!fresh.inner.has_decoded_frame);

        // 3b. Pre-decode keyframe pipeline fault falls back to software av1dec and succeeds.
        fresh.inner.element_name = "av1dec";
        fresh
            .inner
            .ensure_pipeline()
            .expect("rebuild software pipeline before faulting");
        fresh.inner.element_name = "vaav1dec";
        fresh
            .inner
            .active
            .as_ref()
            .expect("active pipeline should exist")
            .appsrc
            .end_of_stream()
            .expect("end_of_stream should succeed");

        let recovered = fresh
            .decode(&valid_keyframe)
            .expect("pre-decode keyframe pipeline fault should fall back to software av1dec");
        assert_eq!(fresh.active_element_name(), "av1dec");
        assert_eq!(recovered.width, 64);
        assert_eq!(recovered.height, 64);
        assert!(fresh.inner.has_decoded_frame);
    }

    #[cfg(target_os = "linux")]
    fn encode_synthetic_h264_keyframe(width: u32, height: u32) -> Vec<u8> {
        ensure_gst_init().expect("GStreamer should initialize for test H.264 encode");

        let enc_name = if gst::ElementFactory::find("openh264enc").is_some() {
            "openh264enc"
        } else {
            "x264enc"
        };

        let pipeline = gst::Pipeline::new();
        let src_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(30, 1))
            .build();
        let appsrc = gst_app::AppSrc::builder()
            .name("test-h264-enc-src")
            .is_live(true)
            .format(gst::Format::Time)
            .build();
        appsrc.set_caps(Some(&src_caps));

        let videoconvert = gst::ElementFactory::make("videoconvert")
            .name("test-h264-enc-convert")
            .build()
            .expect("videoconvert should be available");
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .name("test-h264-enc-caps")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "I420")
                    .build(),
            )
            .build()
            .expect("capsfilter should be available");
        let encoder = gst::ElementFactory::make(enc_name)
            .name("test-h264-enc")
            .build()
            .unwrap_or_else(|e| {
                panic!("software H.264 encoder `{enc_name}` should be available: {e}")
            });
        if enc_name == "x264enc" {
            if encoder.find_property("tune").is_some() {
                encoder.set_property_from_str("tune", "zerolatency");
            }
            if encoder.find_property("speed-preset").is_some() {
                encoder.set_property_from_str("speed-preset", "ultrafast");
            }
            if encoder.find_property("byte-stream").is_some() {
                encoder.set_property("byte-stream", true);
            }
        }
        let h264parse = gst::ElementFactory::make("h264parse")
            .name("test-h264-enc-parse")
            .build()
            .expect("h264parse should be available");
        if h264parse.find_property("config-interval").is_some() {
            h264parse.set_property("config-interval", -1i32);
        }

        let sink_caps = gst::Caps::builder("video/x-h264")
            .field("stream-format", "byte-stream")
            .field("alignment", "au")
            .build();
        let appsink = gst_app::AppSink::builder()
            .name("test-h264-enc-sink")
            .caps(&sink_caps)
            .max_buffers(APPSINK_MAX_BUFFERS)
            .sync(false)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &videoconvert,
                &capsfilter,
                &encoder,
                &h264parse,
                appsink.upcast_ref(),
            ])
            .expect("add elements to test H.264 encoder pipeline");
        gst::Element::link_many([
            appsrc.upcast_ref(),
            &videoconvert,
            &capsfilter,
            &encoder,
            &h264parse,
            appsink.upcast_ref(),
        ])
        .expect("link test H.264 encoder pipeline");

        pipeline
            .set_state(gst::State::Playing)
            .expect("test H.264 encoder pipeline should enter Playing");

        let len = (width as usize) * (height as usize) * 4;
        let mut buf = gst::Buffer::with_size(len).expect("allocate test RGBA buffer");
        {
            let buf_mut = buf.get_mut().expect("new buffer is writable");
            buf_mut.set_pts(gst::ClockTime::from_nseconds(0));
            buf_mut.set_duration(gst::ClockTime::from_nseconds(33_333_333));
            let mut mapped = buf_mut.map_writable().expect("map test buffer writable");
            let dst = mapped.as_mut_slice();
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let offset = (y * width as usize + x) * 4;
                    dst[offset] = (x as u8).wrapping_mul(4);
                    dst[offset + 1] = (y as u8).wrapping_mul(4);
                    dst[offset + 2] = 0x80;
                    dst[offset + 3] = 0xFF;
                }
            }
        }

        appsrc
            .push_buffer(buf)
            .expect("push synthetic RGBA frame to test H.264 encoder");
        let sample = appsink
            .try_pull_sample(PULL_SAMPLE_TIMEOUT)
            .expect("pull encoded H.264 keyframe sample");
        let out_buf = sample.buffer().expect("encoded H.264 sample has buffer");
        let map = out_buf
            .map_readable()
            .expect("map encoded H.264 buffer readable");
        let payload = map.as_slice().to_vec();
        drop(map);

        appsrc
            .end_of_stream()
            .expect("test H.264 encoder appsrc end_of_stream should succeed");
        pipeline
            .set_state(gst::State::Null)
            .expect("test H.264 encoder pipeline should enter Null");

        assert!(
            !payload.is_empty(),
            "encoded H.264 keyframe must be non-empty"
        );
        payload
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_h264_decoder_roundtrips_synthetic_h264_stream() {
        let payload = encode_synthetic_h264_keyframe(128, 128);
        let h264_frame = VideoFrameMessage {
            frame_id: 10,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload,
        };

        let mut decoder = ClientVideoDecoder::new();
        let surface = decoder
            .decode(&h264_frame)
            .expect("ClientVideoDecoder should decode synthetic Annex-B H.264 keyframe on Linux");
        assert_eq!(surface.frame_index, 10);
        assert_eq!(surface.width, 128);
        assert_eq!(surface.height, 128);
        assert_eq!(surface.format, PixelFormat::Rgba8);
        assert_eq!(surface.data.len(), 128 * 128 * 4);
        assert_eq!(surface.timestamp_us, 33_333);
        assert_eq!(surface.monitor_id, 1);
    }

    #[test]
    fn test_client_video_decoder_propagates_monitor_id() {
        let frame = VideoFrameMessage {
            frame_id: 7,
            monitor_id: 2,
            timestamp_us: 16_666,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: 4,
            height: 4,
            stride: 16,
            format: PixelFormat::Bgra8,
            payload: vec![0x42; 4 * 4 * 4],
        };

        let mut decoder = ClientVideoDecoder::new();
        let surface = decoder
            .decode(&frame)
            .expect("ClientVideoDecoder should pass RawBgra through");
        assert_eq!(surface.frame_index, 7);
        assert_eq!(surface.monitor_id, 2);
        assert_eq!(surface.width, 4);
        assert_eq!(surface.height, 4);
        assert_eq!(surface.format, PixelFormat::Bgra8);
        assert_eq!(surface.data.len(), 4 * 4 * 4);
        assert_eq!(surface.timestamp_us, 16_666);
    }

    #[test]
    fn test_gst_decode_buffering_state_bounds_and_fallback_decisions() {
        let mut state = GstDecodeBufferingState::new();
        assert_eq!(state.consecutive_buffered_frames(), 0);
        assert!(!state.saw_keyframe_since_open());

        // 1..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES keep the pipeline alive.
        for i in 1..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let action = state.on_non_error_timeout(true, true, i == 1);
            assert_eq!(action, GstDecodeBufferingAction::BufferKeepPipeline);
            assert_eq!(state.consecutive_buffered_frames(), i);
            assert!(state.saw_keyframe_since_open());
        }

        // A decoded frame resets the consecutive buffered count while preserving keyframe history.
        state.on_frame_decoded();
        assert_eq!(state.consecutive_buffered_frames(), 0);
        assert!(state.saw_keyframe_since_open());

        // Post-decode stall (has_decoded_frame = true) tears down and reports stall (no SW fallback).
        for _ in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            assert_eq!(
                state.on_non_error_timeout(true, true, false),
                GstDecodeBufferingAction::BufferKeepPipeline
            );
        }
        assert_eq!(
            state.on_non_error_timeout(true, true, false),
            GstDecodeBufferingAction::TearDownAndReportStall
        );
        assert_eq!(state.consecutive_buffered_frames(), 0);
        assert!(!state.saw_keyframe_since_open());

        // Pre-keyframe orphan stall (saw_keyframe_since_open = false) preserves HW decoder.
        for _ in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            assert_eq!(
                state.on_non_error_timeout(true, false, false),
                GstDecodeBufferingAction::BufferKeepPipeline
            );
        }
        assert_eq!(
            state.on_non_error_timeout(true, false, false),
            GstDecodeBufferingAction::TearDownAndReportStall
        );
        assert_eq!(state.consecutive_buffered_frames(), 0);
        assert!(!state.saw_keyframe_since_open());

        // Pre-decode HW stall after seeing a keyframe triggers software fallback.
        state.on_input_frame(true);
        assert!(state.saw_keyframe_since_open());
        for _ in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            assert_eq!(
                state.on_non_error_timeout(true, false, false),
                GstDecodeBufferingAction::BufferKeepPipeline
            );
        }
        assert_eq!(
            state.on_non_error_timeout(true, false, false),
            GstDecodeBufferingAction::TearDownAndFallbackToSoftware
        );
        assert_eq!(state.consecutive_buffered_frames(), 0);
        assert!(!state.saw_keyframe_since_open());

        // Software decoder never requests HW->SW fallback even after seeing a keyframe.
        state.on_input_frame(true);
        for _ in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            assert_eq!(
                state.on_non_error_timeout(false, false, false),
                GstDecodeBufferingAction::BufferKeepPipeline
            );
        }
        assert_eq!(
            state.on_non_error_timeout(false, false, false),
            GstDecodeBufferingAction::TearDownAndReportStall
        );
    }

    #[cfg(target_os = "linux")]
    fn partition_annex_b_sps_pps(payload: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut nal_starts: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < payload.len() {
            if i + 4 <= payload.len() && payload[i..i + 4] == [0x00, 0x00, 0x00, 0x01] {
                nal_starts.push((i, i + 4));
                i += 4;
            } else if i + 3 <= payload.len() && payload[i..i + 3] == [0x00, 0x00, 0x01] {
                nal_starts.push((i, i + 3));
                i += 3;
            } else {
                i += 1;
            }
        }

        let mut param_sets = Vec::new();
        let mut non_param_sets = Vec::with_capacity(payload.len());
        for (idx, &(start, hdr_pos)) in nal_starts.iter().enumerate() {
            let end = nal_starts
                .get(idx + 1)
                .map_or(payload.len(), |&(next_start, _)| next_start);
            if hdr_pos < end {
                let nal_type = payload[hdr_pos] & 0x1F;
                if nal_type == 7 || nal_type == 8 {
                    param_sets.extend_from_slice(&payload[start..end]);
                } else {
                    non_param_sets.extend_from_slice(&payload[start..end]);
                }
            }
        }
        (param_sets, non_param_sets)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_h264_decode_optional_preserves_sps_pps_and_recovers_bounded_stall() {
        let keyframe_payload = encode_synthetic_h264_keyframe(128, 128);
        let (sps_pps_payload, stripped_idr_payload) = partition_annex_b_sps_pps(&keyframe_payload);
        assert!(
            !sps_pps_payload.is_empty()
                && !stripped_idr_payload.is_empty()
                && stripped_idr_payload.len() < keyframe_payload.len(),
            "synthetic H.264 keyframe should contain SPS/PPS NAL units to strip"
        );

        let keyframe = VideoFrameMessage {
            frame_id: 1,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: keyframe_payload,
        };
        let aud_frame = VideoFrameMessage {
            frame_id: 2,
            monitor_id: 1,
            timestamp_us: 66_666,
            codec: VideoCodec::H264,
            is_keyframe: false,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x09, 0x10],
        };
        let stripped_idr_frame = VideoFrameMessage {
            frame_id: 3,
            monitor_id: 1,
            timestamp_us: 100_000,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: stripped_idr_payload,
        };

        // 1. Decode initial keyframe (with SPS+PPS) via decode_optional.
        let mut decoder = GstreamerVideoDecoder::new(VideoCodec::H264, false)
            .expect("software H.264 decoder should initialize");
        let first = decoder
            .decode_optional(&keyframe)
            .expect("initial H.264 keyframe should succeed")
            .expect("initial H.264 keyframe should produce a surface");
        assert_eq!(first.width, 128);
        assert_eq!(first.height, 128);
        assert!(decoder.has_decoded_frame);
        assert_eq!(decoder.buffering.consecutive_buffered_frames(), 0);

        // 2. Non-outputting AUD NAL buffers without tearing down h264parse.
        let buffered = decoder
            .decode_optional(&aud_frame)
            .expect("single AUD NAL should buffer without error");
        assert!(buffered.is_none());
        assert!(decoder.active.is_some());
        assert_eq!(decoder.buffering.consecutive_buffered_frames(), 1);

        // 3. Stripped IDR payload decodes using h264parse's retained cached SPS/PPS.
        let second = decoder
            .decode_optional(&stripped_idr_frame)
            .expect("stripped IDR should decode using retained SPS/PPS")
            .expect("stripped IDR should produce a decoded surface");
        assert_eq!(second.width, 128);
        assert_eq!(second.height, 128);
        assert_eq!(decoder.buffering.consecutive_buffered_frames(), 0);

        // 4. Post-decode bounded stall tears down pipeline while preserving vah264dec.
        decoder.element_name = "vah264dec";
        for i in 1..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut stall_aud = aud_frame.clone();
            stall_aud.frame_id = 10 + u64::from(i);
            stall_aud.timestamp_us = stall_aud.frame_id * 33_333;
            let res = decoder
                .decode_optional(&stall_aud)
                .expect("bounded buffered AUD should return Ok(None)");
            assert!(res.is_none());
            assert!(decoder.active.is_some());
            assert_eq!(decoder.buffering.consecutive_buffered_frames(), i);
        }
        let mut overflow_aud = aud_frame.clone();
        overflow_aud.frame_id = 10 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES) + 1;
        overflow_aud.timestamp_us = overflow_aud.frame_id * 33_333;
        let stall_err = decoder
            .decode_optional(&overflow_aud)
            .expect_err("exceeding MAX_GST_CONSECUTIVE_BUFFERED_FRAMES must report stall");
        assert!(
            stall_err.to_string().contains("appsink")
                && stall_err
                    .to_string()
                    .contains(&MAX_GST_CONSECUTIVE_BUFFERED_FRAMES.to_string()),
            "unexpected stall error message: {stall_err}"
        );
        assert!(decoder.active.is_none());
        assert_eq!(decoder.active_element_name(), "vah264dec");
        assert_eq!(decoder.buffering.consecutive_buffered_frames(), 0);

        // 5. Pre-decode HW stall on a valid decodable keyframe followed by non-keyframe AUD
        // frames switches to software via the cached initial keyframe, keeps the software decoder
        // sticky, and returns Err so ClientSessionPipeline emits LossReport for a fresh IDR.
        let mut hw_stall = GstreamerVideoDecoder::new(VideoCodec::H264, false)
            .expect("software H.264 decoder should initialize for HW stall test");
        hw_stall.element_name = "vah264dec";
        assert!(!hw_stall.has_decoded_frame);
        let appsink_pad = hw_stall
            .active
            .as_ref()
            .expect("active pipeline should exist")
            .appsink
            .static_pad("sink")
            .expect("appsink should have a sink pad");
        appsink_pad.add_probe(gst::PadProbeType::BUFFER, |_pad, _info| {
            gst::PadProbeReturn::Drop
        });
        let mut stalled_keyframe = keyframe.clone();
        stalled_keyframe.frame_id = 101;
        stalled_keyframe.timestamp_us = stalled_keyframe.frame_id * 33_333;
        let first_buffered = hw_stall
            .decode_optional(&stalled_keyframe)
            .expect("stalled valid initial keyframe should buffer without error");
        assert!(first_buffered.is_none());
        assert!(hw_stall.pending_initial_keyframe.is_some());
        for i in 1..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut stall_aud = aud_frame.clone();
            stall_aud.frame_id = 101 + u64::from(i);
            stall_aud.timestamp_us = stall_aud.frame_id * 33_333;
            let res = hw_stall
                .decode_optional(&stall_aud)
                .expect("pre-decode buffered AUD should return Ok(None)");
            assert!(res.is_none());
            assert!(hw_stall.pending_initial_keyframe.is_some());
        }
        let mut hw_overflow_aud = aud_frame.clone();
        hw_overflow_aud.frame_id = 101 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES);
        hw_overflow_aud.timestamp_us = hw_overflow_aud.frame_id * 33_333;
        let fallback_err = hw_stall
            .decode_optional(&hw_overflow_aud)
            .expect_err("cached-keyframe software fallback on non-keyframe overflow must return Err to trigger LossReport");
        assert!(
            fallback_err.to_string().contains("cached initial keyframe"),
            "unexpected cached-keyframe fallback error message: {fallback_err}"
        );
        assert!(hw_stall.has_decoded_frame);
        assert!(hw_stall.pending_initial_keyframe.is_none());
        assert!(
            !is_hardware_decoder_element(hw_stall.active_element_name()),
            "pre-decode HW stall on valid keyframe should fall back to software, got {}",
            hw_stall.active_element_name()
        );
        let mut resync_idr = keyframe.clone();
        resync_idr.frame_id = 101 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES) + 1;
        resync_idr.timestamp_us = resync_idr.frame_id * 33_333;
        let recovered = hw_stall
            .decode_optional(&resync_idr)
            .expect("switched software decoder should decode subsequent fresh IDR")
            .expect("switched software decoder should return decoded surface for fresh IDR");
        assert_eq!(recovered.width, 128);
        assert_eq!(recovered.height, 128);
        assert!(
            !is_hardware_decoder_element(hw_stall.active_element_name()),
            "switched software decoder should remain sticky after fresh IDR"
        );

        // 6. ClientVideoDecoder::decode_optional delegates to GstreamerVideoDecoder on Linux.
        // Hardware VA-API decoders (`vah264dec`) may buffer initial frames in their DPB (or fall
        // back to software after `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` buffered keyframes), so
        // pump keyframes up to the bounded buffering limit + 1 until the first surface arrives.
        let mut client_decoder = ClientVideoDecoder::new();
        let mut client_first = None;
        for i in 0..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut kf = keyframe.clone();
            kf.frame_id = 200 + u64::from(i);
            kf.timestamp_us = kf.frame_id * 33_333;
            if let Some(surface) = client_decoder.decode_optional(&kf).expect(
                "ClientVideoDecoder::decode_optional should decode or buffer H.264 keyframe",
            ) {
                client_first = Some(surface);
                break;
            }
        }
        let client_first = client_first
            .expect("ClientVideoDecoder::decode_optional should return decoded surface");
        assert_eq!(client_first.width, 128);
        assert_eq!(client_first.height, 128);
        assert!(
            client_decoder.h264_decoder.is_some(),
            "ClientVideoDecoder::decode_optional should delegate H.264 to GstreamerVideoDecoder"
        );

        // Push AUD NAL until the decoder buffers without error (`Ok(None)`), allowing any prior
        // HW DPB frame to flush first while keeping the active GStreamer pipeline alive.
        let mut saw_buffered_none = false;
        for i in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut aud = aud_frame.clone();
            aud.frame_id = 300 + u64::from(i);
            aud.timestamp_us = aud.frame_id * 33_333;
            if client_decoder
                .decode_optional(&aud)
                .expect("ClientVideoDecoder::decode_optional should buffer AUD without error")
                .is_none()
            {
                saw_buffered_none = true;
                break;
            }
        }
        assert!(
            saw_buffered_none,
            "ClientVideoDecoder::decode_optional should return Ok(None) for non-outputting AUD"
        );
        assert!(
            client_decoder
                .h264_decoder
                .as_ref()
                .is_some_and(|dec| dec.active.is_some()),
            "ClientVideoDecoder::decode_optional should keep GStreamer pipeline alive across AUD"
        );

        let mut client_second = None;
        for i in 0..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut idr = stripped_idr_frame.clone();
            idr.frame_id = 400 + u64::from(i);
            idr.timestamp_us = idr.frame_id * 33_333;
            if let Some(surface) = client_decoder
                .decode_optional(&idr)
                .expect("ClientVideoDecoder::decode_optional should retain SPS/PPS across AUD")
            {
                client_second = Some(surface);
                break;
            }
        }
        let client_second =
            client_second.expect("ClientVideoDecoder::decode_optional should decode stripped IDR");
        assert_eq!(client_second.width, 128);
        assert_eq!(client_second.height, 128);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_h264_decode_optional_preserves_hw_on_corrupt_initial_keyframe() {
        let keyframe_payload = encode_synthetic_h264_keyframe(128, 128);
        let (sps_pps_payload, _) = partition_annex_b_sps_pps(&keyframe_payload);
        assert!(
            !sps_pps_payload.is_empty(),
            "synthetic H.264 keyframe should contain SPS/PPS NAL units"
        );

        let aud_frame = VideoFrameMessage {
            frame_id: 2,
            monitor_id: 1,
            timestamp_us: 66_666,
            codec: VideoCodec::H264,
            is_keyframe: false,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x09, 0x10],
        };

        // 1. Slice-less SPS/PPS initial keyframe followed by MAX_GST_CONSECUTIVE_BUFFERED_FRAMES
        // AUD frames tears down on overflow without downgrading vah264dec.
        let mut decoder = GstreamerVideoDecoder::new(VideoCodec::H264, false)
            .expect("software H.264 decoder should initialize for corrupt keyframe test");
        decoder.element_name = "vah264dec";
        assert!(!decoder.has_decoded_frame);

        let mut slice_less_keyframe = aud_frame.clone();
        slice_less_keyframe.frame_id = 1;
        slice_less_keyframe.timestamp_us = 33_333;
        slice_less_keyframe.is_keyframe = true;
        slice_less_keyframe.payload = sps_pps_payload.clone();
        assert!(
            decoder
                .decode_optional(&slice_less_keyframe)
                .expect("slice-less initial keyframe should buffer without error")
                .is_none()
        );
        assert!(decoder.pending_initial_keyframe.is_some());

        for i in 1..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut stall_aud = aud_frame.clone();
            stall_aud.frame_id = 1 + u64::from(i);
            stall_aud.timestamp_us = stall_aud.frame_id * 33_333;
            assert!(
                decoder
                    .decode_optional(&stall_aud)
                    .expect("bounded buffered AUD should return Ok(None)")
                    .is_none()
            );
            assert!(decoder.pending_initial_keyframe.is_some());
        }

        let mut overflow_aud = aud_frame.clone();
        overflow_aud.frame_id = 1 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES);
        overflow_aud.timestamp_us = overflow_aud.frame_id * 33_333;
        assert!(
            decoder.decode_optional(&overflow_aud).is_err(),
            "overflow after slice-less initial keyframe must return Err to trigger LossReport"
        );
        assert!(decoder.active.is_none());
        assert!(decoder.pending_initial_keyframe.is_none());
        assert_eq!(decoder.active_element_name(), "vah264dec");

        // 2. MAX_GST_CONSECUTIVE_BUFFERED_FRAMES + 1 consecutive corrupt keyframes preserve vah264dec.
        let mut corrupt_kf_decoder = GstreamerVideoDecoder::new(VideoCodec::H264, false)
            .expect("software H.264 decoder should initialize for consecutive corrupt keyframes");
        corrupt_kf_decoder.element_name = "vah264dec";
        assert!(!corrupt_kf_decoder.has_decoded_frame);

        for i in 1..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut corrupt_kf = slice_less_keyframe.clone();
            corrupt_kf.frame_id = 100 + u64::from(i);
            corrupt_kf.timestamp_us = corrupt_kf.frame_id * 33_333;
            assert!(
                corrupt_kf_decoder
                    .decode_optional(&corrupt_kf)
                    .expect("bounded corrupt keyframe should buffer without error")
                    .is_none()
            );
        }
        let mut overflow_corrupt_kf = slice_less_keyframe;
        overflow_corrupt_kf.frame_id = 100 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES) + 1;
        overflow_corrupt_kf.timestamp_us = overflow_corrupt_kf.frame_id * 33_333;
        assert!(
            corrupt_kf_decoder
                .decode_optional(&overflow_corrupt_kf)
                .is_err(),
            "overflow after consecutive corrupt keyframes must return Err"
        );
        assert!(corrupt_kf_decoder.active.is_none());
        assert!(corrupt_kf_decoder.pending_initial_keyframe.is_none());
        assert_eq!(corrupt_kf_decoder.active_element_name(), "vah264dec");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_gstreamer_h264_decode_optional_cached_vs_current_keyframe_fallback() {
        let keyframe_payload = encode_synthetic_h264_keyframe(128, 128);
        let keyframe = VideoFrameMessage {
            frame_id: 1,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: keyframe_payload,
        };
        let aud_frame = VideoFrameMessage {
            frame_id: 2,
            monitor_id: 1,
            timestamp_us: 66_666,
            codec: VideoCodec::H264,
            is_keyframe: false,
            width: 128,
            height: 128,
            stride: 128,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x09, 0x10],
        };

        let make_stalled_hw_decoder = || {
            let mut decoder = GstreamerVideoDecoder::new(VideoCodec::H264, false)
                .expect("software H.264 decoder should initialize for fallback probe test");
            decoder.element_name = "vah264dec";
            let appsink_pad = decoder
                .active
                .as_ref()
                .expect("active pipeline should exist")
                .appsink
                .static_pad("sink")
                .expect("appsink should have a sink pad");
            appsink_pad.add_probe(gst::PadProbeType::BUFFER, |_pad, _info| {
                gst::PadProbeReturn::Drop
            });
            decoder
        };

        // (a) Non-keyframe stall overflow probes `cached_keyframe`, switches to SW, keeps it
        // sticky, and returns Err so ClientSessionPipeline emits ControlMessage::LossReport.
        let mut cached_fallback_decoder = make_stalled_hw_decoder();
        assert!(
            cached_fallback_decoder
                .decode_optional(&keyframe)
                .expect("initial stalled keyframe should buffer without error")
                .is_none()
        );
        for i in 1..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut aud = aud_frame.clone();
            aud.frame_id = 1 + u64::from(i);
            aud.timestamp_us = aud.frame_id * 33_333;
            assert!(
                cached_fallback_decoder
                    .decode_optional(&aud)
                    .expect("bounded buffered non-keyframe should return Ok(None)")
                    .is_none()
            );
        }
        let mut overflow_aud = aud_frame.clone();
        overflow_aud.frame_id = 1 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES);
        overflow_aud.timestamp_us = overflow_aud.frame_id * 33_333;
        let cached_err = cached_fallback_decoder
            .decode_optional(&overflow_aud)
            .expect_err("cached-keyframe fallback on non-keyframe overflow must return Err");
        assert!(
            cached_err.to_string().contains("cached initial keyframe"),
            "unexpected cached-keyframe fallback error: {cached_err}"
        );
        assert!(
            !is_hardware_decoder_element(cached_fallback_decoder.active_element_name()),
            "cached-keyframe fallback should switch to software, got {}",
            cached_fallback_decoder.active_element_name()
        );
        assert!(cached_fallback_decoder.has_decoded_frame);
        assert!(cached_fallback_decoder.pending_initial_keyframe.is_none());
        assert!(cached_fallback_decoder.active.is_some());

        let mut fresh_idr = keyframe.clone();
        fresh_idr.frame_id = 1 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES) + 1;
        fresh_idr.timestamp_us = fresh_idr.frame_id * 33_333;
        let resynced = cached_fallback_decoder
            .decode_optional(&fresh_idr)
            .expect("sticky software decoder should decode fresh IDR after LossReport")
            .expect("sticky software decoder should output surface for fresh IDR");
        assert_eq!(resynced.width, 128);
        assert_eq!(resynced.height, 128);

        // (b) Valid `current_frame` (`is_keyframe = true`) arriving at stall overflow probes
        // `current_frame`, switches to SW, and returns `Ok(Some(surface))` immediately.
        let mut current_fallback_decoder = make_stalled_hw_decoder();
        assert!(
            current_fallback_decoder
                .decode_optional(&keyframe)
                .expect("initial stalled keyframe should buffer without error")
                .is_none()
        );
        for i in 1..MAX_GST_CONSECUTIVE_BUFFERED_FRAMES {
            let mut aud = aud_frame.clone();
            aud.frame_id = 1 + u64::from(i);
            aud.timestamp_us = aud.frame_id * 33_333;
            assert!(
                current_fallback_decoder
                    .decode_optional(&aud)
                    .expect("bounded buffered non-keyframe should return Ok(None)")
                    .is_none()
            );
        }
        let mut overflow_keyframe = keyframe;
        overflow_keyframe.frame_id = 1 + u64::from(MAX_GST_CONSECUTIVE_BUFFERED_FRAMES);
        overflow_keyframe.timestamp_us = overflow_keyframe.frame_id * 33_333;
        let immediate_surface = current_fallback_decoder
            .decode_optional(&overflow_keyframe)
            .expect("current-keyframe software fallback should succeed immediately")
            .expect("current-keyframe software fallback should return decoded surface");
        assert_eq!(immediate_surface.width, 128);
        assert_eq!(immediate_surface.height, 128);
        assert!(
            !is_hardware_decoder_element(current_fallback_decoder.active_element_name()),
            "current-keyframe fallback should switch to software, got {}",
            current_fallback_decoder.active_element_name()
        );
        assert!(current_fallback_decoder.has_decoded_frame);
        assert!(current_fallback_decoder.pending_initial_keyframe.is_none());
        assert!(current_fallback_decoder.active.is_some());
    }
}
