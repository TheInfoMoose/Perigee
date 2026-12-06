//! Client video decoders, including GStreamer-backed AV1 decoding (`vaav1dec` hardware VA-API
//! preferred, `av1dec` software fallback) and zero-overhead `RawBgra` passthrough.

#[cfg(target_os = "linux")]
use std::sync::OnceLock;

#[cfg(target_os = "linux")]
use anyhow::{Context, anyhow};
use anyhow::{Result, bail};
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

use crate::render::DecodedFrameSurface;

#[cfg(target_os = "linux")]
const PULL_SAMPLE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(2);
#[cfg(target_os = "linux")]
const APPSINK_MAX_BUFFERS: u32 = 2;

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
fn should_fallback_to_software(
    element_name: &str,
    has_decoded_frame: bool,
    is_keyframe: bool,
    is_pipeline_error: bool,
) -> bool {
    element_name == "vaav1dec" && !has_decoded_frame && is_keyframe && is_pipeline_error
}

/// Live AV1 decoder backed by GStreamer (`vaav1dec` hardware VA-API when available and enabled,
/// with automatic software fallback to `av1dec`).
#[cfg(target_os = "linux")]
pub struct GstreamerAv1Decoder {
    element_name: &'static str,
    active: Option<ActiveDecoderPipeline>,
    has_decoded_frame: bool,
}

#[cfg(target_os = "linux")]
impl GstreamerAv1Decoder {
    /// Creates a new GStreamer AV1 decoder, initializing GStreamer and building the decode pipeline.
    pub fn new(prefer_hardware: bool) -> Result<Self> {
        ensure_gst_init()?;
        let mut element_name = if prefer_hardware && gst::ElementFactory::find("vaav1dec").is_some()
        {
            "vaav1dec"
        } else {
            "av1dec"
        };
        let active = match Self::build_pipeline(element_name) {
            Ok(active) => active,
            Err(err) if element_name == "vaav1dec" => {
                warn!(
                    error = %err,
                    "Hardware vaav1dec pipeline failed to build; falling back to software av1dec"
                );
                element_name = "av1dec";
                Self::build_pipeline(element_name)?
            }
            Err(err) => return Err(err),
        };
        info!(element = element_name, "Initialized GstreamerAv1Decoder");
        Ok(Self {
            element_name,
            active: Some(active),
            has_decoded_frame: false,
        })
    }

    /// Returns the GStreamer decoder element name selected for this instance (`"vaav1dec"` or `"av1dec"`).
    pub fn active_element_name(&self) -> &'static str {
        self.element_name
    }

    fn tear_down_pipeline(&mut self) {
        if let Some(active) = self.active.take() {
            active.shutdown();
        }
    }

    fn fallback_to_software(&mut self, reason: &anyhow::Error) {
        warn!(
            error = %reason,
            "Hardware vaav1dec failed at runtime; falling back to software av1dec"
        );
        self.tear_down_pipeline();
        self.element_name = "av1dec";
    }

    fn build_pipeline(element_name: &'static str) -> Result<ActiveDecoderPipeline> {
        let pipeline = gst::Pipeline::new();

        let appsrc = gst_app::AppSrc::builder()
            .name("perigee-av1-dec-src")
            .is_live(true)
            .format(gst::Format::Time)
            .build();
        let src_caps = gst::Caps::builder("video/x-av1")
            .field("stream-format", "obu-stream")
            .field("alignment", "tu")
            .build();
        appsrc.set_caps(Some(&src_caps));

        let av1parse = gst::ElementFactory::make("av1parse")
            .name("perigee-av1-dec-parse")
            .build()
            .context("failed to create GStreamer element `av1parse`")?;

        let decoder = gst::ElementFactory::make(element_name)
            .name("perigee-av1-dec")
            .build()
            .with_context(|| format!("failed to create GStreamer decoder `{element_name}`"))?;

        let videoconvert = gst::ElementFactory::make("videoconvert")
            .name("perigee-av1-dec-convert")
            .build()
            .context("failed to create GStreamer element `videoconvert`")?;

        let sink_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .build();
        let appsink = gst_app::AppSink::builder()
            .name("perigee-av1-dec-sink")
            .caps(&sink_caps)
            .max_buffers(APPSINK_MAX_BUFFERS)
            .sync(false)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &av1parse,
                &decoder,
                &videoconvert,
                appsink.upcast_ref(),
            ])
            .context("failed to add elements to GStreamer AV1 decoder pipeline")?;

        gst::Element::link_many([
            appsrc.upcast_ref(),
            &av1parse,
            &decoder,
            &videoconvert,
            appsink.upcast_ref(),
        ])
        .context("failed to link GStreamer AV1 decoder pipeline")?;

        pipeline
            .set_state(gst::State::Playing)
            .context("failed to transition GStreamer AV1 decoder pipeline to Playing")?;

        debug!(
            element = element_name,
            "Built GStreamer AV1 decoder pipeline"
        );

        Ok(ActiveDecoderPipeline {
            pipeline,
            appsrc,
            appsink,
        })
    }

    fn ensure_pipeline(&mut self) -> Result<&ActiveDecoderPipeline> {
        if self.active.is_none() {
            let built = match Self::build_pipeline(self.element_name) {
                Ok(built) => built,
                Err(err) if self.element_name == "vaav1dec" => {
                    self.fallback_to_software(&err);
                    Self::build_pipeline(self.element_name)?
                }
                Err(err) => return Err(err),
            };
            self.active = Some(built);
        }
        self.active
            .as_ref()
            .ok_or_else(|| anyhow!("GStreamer AV1 decoder pipeline was not initialized"))
    }

    fn decode_once(
        &mut self,
        frame: &VideoFrameMessage,
    ) -> std::result::Result<DecodedFrameSurface, DecodeError> {
        let mut gst_buf = gst::Buffer::with_size(frame.payload.len())
            .context("failed to allocate GStreamer buffer for AV1 frame")
            .map_err(DecodeError::Pipeline)?;
        {
            let buf_mut = gst_buf
                .get_mut()
                .ok_or_else(|| anyhow!("newly allocated GStreamer buffer is not writable"))
                .map_err(DecodeError::Pipeline)?;
            buf_mut.set_pts(gst::ClockTime::from_useconds(frame.timestamp_us));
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
                "failed to push AV1 frame to GStreamer appsrc: {err:?}"
            )));
        }

        let sample = {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| anyhow!("GStreamer AV1 decoder pipeline missing after push"))
                .map_err(DecodeError::Pipeline)?;
            match active.appsink.try_pull_sample(PULL_SAMPLE_TIMEOUT) {
                Some(sample) => Ok(sample),
                None => {
                    if let Some(bus_err) = poll_bus_error(&active.pipeline) {
                        Err(DecodeError::Pipeline(anyhow!(
                            "GStreamer AV1 decoder pipeline error: {bus_err}"
                        )))
                    } else {
                        Err(DecodeError::TimeoutOrInput(anyhow!(
                            "timed out waiting for decoded RGBA frame from GStreamer appsink after {}s",
                            PULL_SAMPLE_TIMEOUT.seconds()
                        )))
                    }
                }
            }
        };

        let sample = match sample {
            Ok(sample) => sample,
            Err(err) => {
                self.tear_down_pipeline();
                return Err(err);
            }
        };

        extract_rgba_surface(frame, &sample).map_err(DecodeError::Pipeline)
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
        width,
        height,
        format: PixelFormat::Rgba8,
        data,
        timestamp_us: frame.timestamp_us,
    })
}

#[cfg(target_os = "linux")]
impl Drop for GstreamerAv1Decoder {
    fn drop(&mut self) {
        self.tear_down_pipeline();
    }
}

#[cfg(target_os = "linux")]
impl VideoDecoder for GstreamerAv1Decoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        if frame.codec != VideoCodec::AV1 {
            bail!(
                "GstreamerAv1Decoder only supports VideoCodec::AV1, got {:?}",
                frame.codec
            );
        }
        if frame.payload.is_empty() {
            bail!("cannot decode empty AV1 frame payload");
        }

        match self.decode_once(frame) {
            Ok(surface) => {
                self.has_decoded_frame = true;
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
                self.fallback_to_software(err.as_anyhow());
                let surface = self.decode_once(frame).map_err(DecodeError::into_anyhow)?;
                self.has_decoded_frame = true;
                Ok(surface)
            }
            Err(err) => Err(err.into_anyhow()),
        }
    }
}

/// Client-side multi-codec decoder that passes `VideoCodec::RawBgra` frames through without
/// GStreamer overhead and lazily initializes the AV1 decoder on the first `VideoCodec::AV1` frame
/// (Linux GStreamer backend).
#[derive(Default)]
pub struct ClientVideoDecoder {
    #[cfg(target_os = "linux")]
    av1_decoder: Option<GstreamerAv1Decoder>,
}

impl ClientVideoDecoder {
    /// Creates a new [`ClientVideoDecoder`] with lazy AV1 initialization.
    pub fn new() -> Self {
        Self::default()
    }
}

impl VideoDecoder for ClientVideoDecoder {
    fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface> {
        match frame.codec {
            VideoCodec::RawBgra => Ok(DecodedFrameSurface {
                frame_index: frame.frame_id,
                width: frame.width,
                height: frame.height,
                format: frame.format,
                data: frame.payload.clone(),
                timestamp_us: frame.timestamp_us,
            }),
            #[cfg(target_os = "linux")]
            VideoCodec::AV1 => {
                if self.av1_decoder.is_none() {
                    self.av1_decoder = Some(GstreamerAv1Decoder::new(true)?);
                }
                let decoder = self
                    .av1_decoder
                    .as_mut()
                    .ok_or_else(|| anyhow!("AV1 decoder was not initialized"))?;
                decoder.decode(frame)
            }
            #[cfg(not(target_os = "linux"))]
            VideoCodec::AV1 => {
                bail!(
                    "AV1 decoding via GStreamer is only available on Linux until native macOS/Windows decoders are implemented"
                )
            }
            VideoCodec::H265 | VideoCodec::H264 => {
                bail!(
                    "unsupported video codec {:?}: only AV1 and RawBgra are supported",
                    frame.codec
                )
            }
        }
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
    fn test_client_video_decoder_passthrough_raw_and_rejects_h264() {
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

        let h264_frame = VideoFrameMessage {
            frame_id: 8,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 64,
            height: 64,
            stride: 64,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x67],
        };
        assert!(decoder.decode(&h264_frame).is_err());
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

        let h264_frame = VideoFrameMessage {
            frame_id: 43,
            monitor_id: 1,
            timestamp_us: 33_333,
            codec: VideoCodec::H264,
            is_keyframe: true,
            width: 64,
            height: 64,
            stride: 64,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x67],
        };
        assert!(decoder.decode(&h264_frame).is_err());

        let h265_frame = VideoFrameMessage {
            frame_id: 44,
            monitor_id: 1,
            timestamp_us: 50_000,
            codec: VideoCodec::H265,
            is_keyframe: true,
            width: 64,
            height: 64,
            stride: 64,
            format: PixelFormat::NV12,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x40],
        };
        assert!(decoder.decode(&h265_frame).is_err());

        #[cfg(not(target_os = "linux"))]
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
                .expect_err("AV1 decoding should fail on non-Linux platforms");
            let msg = err.to_string();
            assert!(
                msg.contains("Linux") && msg.contains("GStreamer"),
                "unexpected AV1 error message: {msg}"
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
        assert!(decoder.has_decoded_frame);

        // 2. Post-decode fault with vaav1dec preserves vaav1dec instead of falling back.
        decoder.element_name = "vaav1dec";
        decoder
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
            .ensure_pipeline()
            .expect("fresh pipeline should be initialized");
        assert!(!fresh.has_decoded_frame);

        // 3a. Pre-decode non-keyframe fault preserves vaav1dec.
        fresh.element_name = "vaav1dec";
        fresh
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
        assert!(!fresh.has_decoded_frame);

        // 3b. Pre-decode keyframe pipeline fault falls back to software av1dec and succeeds.
        fresh.element_name = "av1dec";
        fresh
            .ensure_pipeline()
            .expect("rebuild software pipeline before faulting");
        fresh.element_name = "vaav1dec";
        fresh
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
        assert!(fresh.has_decoded_frame);
    }
}
