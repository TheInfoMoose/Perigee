//! Elevated Host Session Controller & Daemon Service Orchestrator.
//!
//! Coordinates per-session GPU frame capture, hardware/software video encoding,
//! OS input injection, and 20 ms Opus audio loopback. Peers are authenticated by mutual TLS
//! in `perigee-net` before a session handshake starts; the daemon only validates the
//! `ClientHello`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::sync::{Mutex, mpsc, watch};
use tracing::{debug, error, info, warn};

use perigee_channels::VirtualChannelManager;
use perigee_common::RuntimeEnvironment;
use perigee_net::{NodeIdentity, OsAuthenticator, QuicConnectionManager, node_key_to_hex};
use perigee_protocol::{
    ControlMessage, HandshakeMessage, MonitorInfo, PixelFormat, TopologyMessage, VideoCodec,
    WireMessage, decode_length_prefixed,
};

use crate::audio::HostAudioCapturer;
use crate::backends::{
    CaptureMode, FrameCapturer, LayoutSink, ResizeOutcome, diff_monitor_layouts,
    validate_and_normalize_resize_request,
};
use crate::encoder::{EncoderConfig, VideoEncoder};
#[cfg(target_os = "linux")]
use crate::encoder_gst::GstreamerVideoEncoder;
use crate::{
    CaptureBackendType, CapturedFrame, HostCodec, HostInputInjector, MediaMode, NativeInputInjector,
};

/// Default maximum width for stand-in synthetic frames.
pub const STANDIN_FRAME_WIDTH: u32 = 320;

/// Default maximum height for stand-in synthetic frames.
pub const STANDIN_FRAME_HEIGHT: u32 = 180;

/// Maximum stand-in resize width (`1920x1080x4 = 8.29 MiB < MAX_WIRE_FRAME_BYTES`).
pub const STANDIN_MAX_RESIZE_WIDTH: u32 = 1920;

/// Maximum stand-in resize height (`1920x1080x4 = 8.29 MiB < MAX_WIRE_FRAME_BYTES`).
pub const STANDIN_MAX_RESIZE_HEIGHT: u32 = 1080;

/// Non-probing synthetic frame capturer for [`MediaMode::StandIn`].
///
/// Never probes Wayland, X11, CoreGraphics, or DXGI displays; emits deterministic
/// full-frame `Bgra8` payloads of `width * height * 4` bytes.
pub struct StandInCapturer {
    backend: CaptureBackendType,
    display_id: u32,
    width: u32,
    height: u32,
    scale_factor: f32,
    frame_index: u64,
}

impl StandInCapturer {
    /// Creates a new [`StandInCapturer`] clamped to at least `1x1`.
    pub fn new(backend: CaptureBackendType, display_id: u32, width: u32, height: u32) -> Self {
        Self {
            backend,
            display_id,
            width: width.max(1),
            height: height.max(1),
            scale_factor: 1.0,
            frame_index: 0,
        }
    }
}

impl FrameCapturer for StandInCapturer {
    fn backend_type(&self) -> CaptureBackendType {
        self.backend
    }

    fn is_live_display(&self) -> bool {
        false
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
        Ok(vec![MonitorInfo {
            monitor_id: self.display_id,
            name: format!("Stand-In Display {}", self.display_id),
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
            scale_factor: self.scale_factor,
            refresh_rate_hz: 60,
            is_primary: true,
        }])
    }

    fn apply_resize_request(
        &mut self,
        _monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<ResizeOutcome> {
        let (validated_w, validated_h, normalized_scale) =
            validate_and_normalize_resize_request(width, height, scale_factor)?;
        self.width = validated_w.min(STANDIN_MAX_RESIZE_WIDTH);
        self.height = validated_h.min(STANDIN_MAX_RESIZE_HEIGHT);
        self.scale_factor = normalized_scale;
        Ok(ResizeOutcome::Applied(self.enumerate_monitors()?))
    }

    fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
        self.frame_index += 1;
        let stride = self.width * 4;
        let byte_len = (stride as usize) * (self.height as usize);
        let mut data = vec![0u8; byte_len];
        let frame_byte = (self.frame_index & 0xFF) as u8;
        for row in 0..self.height as usize {
            let row_offset = row * (stride as usize);
            for col in 0..self.width as usize {
                let px = row_offset + col * 4;
                data[px] = ((col as u8).wrapping_add(frame_byte)).max(1);
                data[px + 1] = ((row as u8).wrapping_add(frame_byte)).max(1);
                data[px + 2] = 0x40u8.wrapping_add(frame_byte).max(1);
                data[px + 3] = 0xFF;
            }
        }
        let timestamp_us = self.frame_index.saturating_mul(16_667);
        Ok(CapturedFrame {
            frame_index: self.frame_index,
            timestamp_us,
            display_id: self.display_id,
            width: self.width,
            height: self.height,
            stride,
            pixel_format: PixelFormat::Bgra8,
            data,
            is_dmabuf_or_metal_handle: false,
        })
    }
}

/// Returns the priority-ordered wire [`VideoCodec`]s offered by a host configured with
/// `media` and `codec` on the current operating system.
pub fn host_offered_video_codecs(media: MediaMode, codec: HostCodec) -> Vec<VideoCodec> {
    match (media, codec) {
        (MediaMode::StandIn, HostCodec::Raw) => vec![VideoCodec::RawBgra],
        (MediaMode::Live | MediaMode::FollowSeat, HostCodec::Raw) => Vec::new(),
        (_, HostCodec::Av1) => {
            #[cfg(target_os = "linux")]
            {
                vec![VideoCodec::AV1, VideoCodec::H264]
            }
            #[cfg(target_os = "windows")]
            {
                crate::encoder_mf::available_mf_encoder_codecs()
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                Vec::new()
            }
        }
        (_, HostCodec::H264) => {
            #[cfg(target_os = "linux")]
            {
                vec![VideoCodec::H264]
            }
            #[cfg(target_os = "windows")]
            {
                if crate::encoder_mf::available_mf_encoder_codecs().contains(&VideoCodec::H264) {
                    vec![VideoCodec::H264]
                } else {
                    Vec::new()
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                Vec::new()
            }
        }
    }
}

/// Frames per second of live (raw-frame) media sessions.
pub const LIVE_RAW_FPS: u32 = 10;

/// Frames per second of live AV1 media sessions.
pub const LIVE_AV1_FPS: u32 = 30;

/// Maximum number of encoded video frames buffered for outbound QUIC transmission before dropping.
pub(crate) const MAX_OUTBOUND_VIDEO_BACKLOG: usize = 2;

/// Called with the size of each frame sent to the client, so pixel-space input can be scaled.
type ScreenSink = Arc<dyn Fn(u32, u32) + Send + Sync>;

/// Called when a session stops, to end a capture source the capture thread may be blocked on.
type CaptureStop = Arc<dyn Fn() + Send + Sync>;

/// Latest-wins pending display resize request queued by [`HostSessionEngine::handle_incoming_wire_message`].
#[derive(Debug, Clone, Copy)]
struct PendingResizeRequest {
    monitor_id: u32,
    width: u32,
    height: u32,
    scale_factor: f32,
}

/// A session's capturer, encoder, input injector, optional screen-size sink, optional layout sink,
/// and optional capture stop.
type SessionMedia = (
    Box<dyn FrameCapturer>,
    Box<dyn VideoEncoder>,
    Arc<dyn HostInputInjector>,
    Option<ScreenSink>,
    Option<LayoutSink>,
    Option<CaptureStop>,
);

/// Internal options for building a [`HostSessionEngine`].
struct SessionBuildOptions {
    media: MediaMode,
    codec: HostCodec,
    output_index: usize,
    capture_mode: CaptureMode,
    broker_socket: Option<PathBuf>,
    channel_manager: Option<Arc<VirtualChannelManager>>,
}

/// Active Session Controller on Host Daemon
pub struct HostSessionEngine {
    pub session_id: String,
    pub backend_type: CaptureBackendType,
    pub capturer: Arc<Mutex<Box<dyn FrameCapturer>>>,
    pub encoder: Arc<Mutex<Box<dyn VideoEncoder>>>,
    pub input_injector: Arc<dyn HostInputInjector>,
    pub audio_capturer: HostAudioCapturer,
    pub channel_manager: Arc<VirtualChannelManager>,
    pub force_keyframe_flag: Arc<AtomicBool>,
    pub last_acked_frame_id: Arc<AtomicU64>,
    pub is_active: Arc<AtomicBool>,
    stop_tx: Arc<watch::Sender<bool>>,
    frame_interval: Duration,
    screen_sink: Option<ScreenSink>,
    layout_sink: Option<LayoutSink>,
    output_index: usize,
    capture_stop: Option<CaptureStop>,
    pending_resize: Arc<std::sync::Mutex<Option<PendingResizeRequest>>>,
}

/// Resolves the actively captured monitor ID for host input-injector [`LayoutSink`] updates.
///
/// Precedence:
/// 1. `captured_display_id` when `Some(id)` with `id > 0` and present in `monitors`.
/// 2. `monitors.get(output_index).map(|m| m.monitor_id)`.
/// 3. `captured_display_id` when `Some(id)` with `id > 0`.
/// 4. Primary monitor (`m.is_primary`), else `monitors.first()`, else `(output_index as u32).saturating_add(1)`.
fn resolve_captured_monitor_id(
    monitors: &[MonitorInfo],
    captured_display_id: Option<u32>,
    output_index: usize,
) -> u32 {
    if let Some(id) = captured_display_id
        && id > 0
        && monitors.iter().any(|m| m.monitor_id == id)
    {
        return id;
    }
    if let Some(monitor) = monitors.get(output_index) {
        return monitor.monitor_id;
    }
    if let Some(id) = captured_display_id
        && id > 0
    {
        return id;
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| m.monitor_id)
        .unwrap_or_else(|| (output_index as u32).saturating_add(1))
}

impl HostSessionEngine {
    /// Creates a new [`HostSessionEngine`] for an authenticated remote viewer session.
    pub fn new(
        session_id: String,
        backend_type: CaptureBackendType,
        encoder_config: EncoderConfig,
    ) -> Result<Self> {
        Self::with_media(session_id, backend_type, encoder_config, MediaMode::StandIn)
    }

    /// Creates a [`HostSessionEngine`] whose capture, encoder and input follow `media`,
    /// selecting [`HostCodec::Raw`] for [`MediaMode::StandIn`] and [`HostCodec::Av1`] for
    /// [`MediaMode::Live`] and [`MediaMode::FollowSeat`].
    pub fn with_media(
        session_id: String,
        backend_type: CaptureBackendType,
        encoder_config: EncoderConfig,
        media: MediaMode,
    ) -> Result<Self> {
        let codec = match media {
            MediaMode::StandIn => HostCodec::Raw,
            MediaMode::Live | MediaMode::FollowSeat => HostCodec::Av1,
        };
        Self::with_media_and_codec(session_id, backend_type, encoder_config, media, codec)
    }

    /// Creates a [`HostSessionEngine`] whose capture, encoder and input follow `media` and `codec`,
    /// targeting output `0`.
    pub fn with_media_and_codec(
        session_id: String,
        backend: CaptureBackendType,
        encoder_config: EncoderConfig,
        media: MediaMode,
        codec: HostCodec,
    ) -> Result<Self> {
        Self::with_media_codec_and_output(session_id, backend, encoder_config, media, codec, 0)
    }

    /// Creates a [`HostSessionEngine`] whose capture, encoder and input follow `media`, `codec`,
    /// and `output_index`, using [`CaptureMode::Auto`].
    pub fn with_media_codec_and_output(
        session_id: String,
        backend: CaptureBackendType,
        encoder_config: EncoderConfig,
        media: MediaMode,
        codec: HostCodec,
        output_index: usize,
    ) -> Result<Self> {
        Self::with_media_codec_output_and_capture_mode(
            session_id,
            backend,
            encoder_config,
            media,
            codec,
            output_index,
            CaptureMode::Auto,
        )
    }

    /// Creates a [`HostSessionEngine`] whose capture, encoder and input follow `media`, `codec`,
    /// `output_index`, and `capture_mode`.
    pub fn with_media_codec_output_and_capture_mode(
        session_id: String,
        backend: CaptureBackendType,
        encoder_config: EncoderConfig,
        media: MediaMode,
        codec: HostCodec,
        output_index: usize,
        capture_mode: CaptureMode,
    ) -> Result<Self> {
        Self::with_session_options(
            session_id,
            backend,
            encoder_config,
            SessionBuildOptions {
                media,
                codec,
                output_index,
                capture_mode,
                broker_socket: None,
                channel_manager: None,
            },
        )
    }

    fn with_session_options(
        session_id: String,
        backend: CaptureBackendType,
        mut encoder_config: EncoderConfig,
        options: SessionBuildOptions,
    ) -> Result<Self> {
        let SessionBuildOptions {
            media,
            codec,
            output_index,
            capture_mode,
            broker_socket,
            channel_manager,
        } = options;
        if matches!(media, MediaMode::Live | MediaMode::FollowSeat) && codec == HostCodec::Raw {
            anyhow::bail!(
                "RawVideoEncoder is retired from live/follow-seat sessions; use HostCodec::Av1 or HostCodec::H264"
            );
        }
        let fps = match media {
            MediaMode::StandIn => encoder_config.target_fps,
            MediaMode::Live | MediaMode::FollowSeat => LIVE_AV1_FPS,
        };
        let frame_interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));
        let (capturer, encoder, input_injector, screen_sink, layout_sink, capture_stop) =
            match media {
                MediaMode::StandIn => {
                    let width = encoder_config.width.clamp(1, STANDIN_FRAME_WIDTH);
                    let height = encoder_config.height.clamp(1, STANDIN_FRAME_HEIGHT);
                    encoder_config.width = width;
                    encoder_config.height = height;
                    let capturer: Box<dyn FrameCapturer> =
                        Box::new(StandInCapturer::new(backend, 1, width, height));
                    let encoder: Box<dyn VideoEncoder> = match codec {
                        HostCodec::Raw => {
                            encoder_config.codec = VideoCodec::RawBgra;
                            Box::new(crate::encoder::RawVideoEncoder::new(encoder_config))
                        }
                        HostCodec::Av1 | HostCodec::H264 => {
                            Self::build_standin_compressed_encoder(encoder_config, codec)?
                        }
                    };
                    let injector: Arc<dyn HostInputInjector> =
                        Arc::new(NativeInputInjector::new_standin(backend));
                    (capturer, encoder, injector, None, None, None)
                }
                MediaMode::Live => {
                    Self::build_live_media(encoder_config, codec, output_index, capture_mode)?
                }
                MediaMode::FollowSeat => Self::build_follow_seat_media(
                    encoder_config,
                    codec,
                    output_index,
                    capture_mode,
                    broker_socket,
                )?,
            };
        let (stop_tx, _) = watch::channel(false);
        let channel_manager = channel_manager.unwrap_or_else(|| match media {
            MediaMode::StandIn => Arc::new(VirtualChannelManager::new_in_memory()),
            MediaMode::Live | MediaMode::FollowSeat => Arc::new(VirtualChannelManager::new()),
        });

        Ok(Self {
            session_id,
            backend_type: backend,
            capturer: Arc::new(Mutex::new(capturer)),
            encoder: Arc::new(Mutex::new(encoder)),
            input_injector,
            audio_capturer: HostAudioCapturer::new(backend),
            channel_manager,
            force_keyframe_flag: Arc::new(AtomicBool::new(true)),
            last_acked_frame_id: Arc::new(AtomicU64::new(0)),
            is_active: Arc::new(AtomicBool::new(true)),
            stop_tx: Arc::new(stop_tx),
            frame_interval,
            screen_sink,
            layout_sink,
            output_index,
            capture_stop,
            pending_resize: Arc::new(std::sync::Mutex::new(None)),
        })
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn build_standin_compressed_encoder(
        mut encoder_config: EncoderConfig,
        codec: HostCodec,
    ) -> Result<Box<dyn VideoEncoder>> {
        encoder_config.codec = match codec {
            HostCodec::Av1 => VideoCodec::AV1,
            HostCodec::H264 => VideoCodec::H264,
            HostCodec::Raw => anyhow::bail!(
                "build_standin_compressed_encoder requires HostCodec::Av1 or HostCodec::H264"
            ),
        };
        #[cfg(target_os = "linux")]
        {
            encoder_config.enable_hardware_accel = false;
            Ok(Box::new(GstreamerVideoEncoder::new(encoder_config)?))
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Box::new(
                crate::encoder_mf::MediaFoundationVideoEncoder::new(encoder_config)?,
            ))
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn build_standin_compressed_encoder(
        _encoder_config: EncoderConfig,
        codec: HostCodec,
    ) -> Result<Box<dyn VideoEncoder>> {
        anyhow::bail!(
            "Compressed video encoding ({codec:?}) is only available on Linux (GStreamer) and Windows (Media Foundation); use --codec raw for stand-in sessions on this OS"
        )
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn build_live_encoder(
        mut encoder_config: EncoderConfig,
        codec: HostCodec,
    ) -> Result<Box<dyn VideoEncoder>> {
        let wire_codec = match codec {
            HostCodec::Raw => anyhow::bail!(
                "RawVideoEncoder is retired from live/follow-seat sessions; use HostCodec::Av1 or HostCodec::H264"
            ),
            HostCodec::Av1 => VideoCodec::AV1,
            HostCodec::H264 => VideoCodec::H264,
        };
        encoder_config.codec = wire_codec;
        encoder_config.enable_hardware_accel = true;
        encoder_config.target_fps = LIVE_AV1_FPS;
        #[cfg(target_os = "linux")]
        {
            Ok(Box::new(GstreamerVideoEncoder::new(encoder_config)?))
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Box::new(
                crate::encoder_mf::MediaFoundationVideoEncoder::new(encoder_config)?,
            ))
        }
    }

    /// Linux live media: Wayland DMA-BUF/SHM capture of `output_index`, raw or AV1 frames, uinput input.
    #[cfg(target_os = "linux")]
    fn build_live_media(
        encoder_config: EncoderConfig,
        codec: HostCodec,
        output_index: usize,
        capture_mode: CaptureMode,
    ) -> Result<SessionMedia> {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .context("live media needs XDG_RUNTIME_DIR for its Wayland capture buffers")?;
        let wayland_capturer = crate::backends::WaylandCapturer::connect(
            None,
            &runtime_dir,
            output_index,
            capture_mode,
        )
        .context("failed to start Wayland capture (is WAYLAND_DISPLAY set?)")?;
        let cancel = wayland_capturer.canceller();
        let capture_stop: CaptureStop = Arc::new(move || cancel.cancel());
        let uinput = Arc::new(
            crate::backends::UinputInjector::new(
                wayland_capturer.width(),
                wayland_capturer.height(),
            )
            .context("failed to create the /dev/uinput devices")?,
        );
        if let Ok(monitors) = wayland_capturer.enumerate_monitors()
            && !monitors.is_empty()
        {
            uinput.set_output_layout(monitors, output_index as u32 + 1);
        }
        let sink_target = uinput.clone();
        let screen_sink: ScreenSink = Arc::new(move |width, height| {
            sink_target.set_screen_size(width, height);
        });
        let layout_target = uinput.clone();
        let layout_sink: LayoutSink = Arc::new(move |monitors, active_monitor_id| {
            layout_target.set_output_layout(monitors, active_monitor_id);
        });
        let capturer: Box<dyn FrameCapturer> = Box::new(wayland_capturer);
        let encoder = Self::build_live_encoder(encoder_config, codec)?;
        let injector: Arc<dyn HostInputInjector> = uinput;
        Ok((
            capturer,
            encoder,
            injector,
            Some(screen_sink),
            Some(layout_sink),
            Some(capture_stop),
        ))
    }

    /// Windows live media: DXGI Desktop Duplication capture of `output_index`, Media Foundation
    /// AV1/H.264 encoding, and Win32 `SendInput` injection.
    #[cfg(target_os = "windows")]
    fn build_live_media(
        encoder_config: EncoderConfig,
        codec: HostCodec,
        output_index: usize,
        _capture_mode: CaptureMode,
    ) -> Result<SessionMedia> {
        let dxgi_capturer = crate::backends::WindowsDxgiCapturer::connect_live(output_index)
            .context("failed to start Windows DXGI live capture")?;
        let injector = Arc::new(crate::backends::WindowsSendInputInjector::new_live(
            dxgi_capturer.width(),
            dxgi_capturer.height(),
        ));
        if let Ok(monitors) = dxgi_capturer.enumerate_monitors()
            && !monitors.is_empty()
        {
            let active_monitor_id = monitors
                .get(output_index)
                .map(|m| m.monitor_id)
                .unwrap_or(output_index as u32 + 1);
            injector.set_output_layout(monitors, active_monitor_id);
        }
        let sink_target = injector.clone();
        let screen_sink: ScreenSink = Arc::new(move |width, height| {
            sink_target.set_screen_size(width, height);
        });
        let layout_target = injector.clone();
        let layout_sink: LayoutSink = Arc::new(move |monitors, active_monitor_id| {
            layout_target.set_output_layout(monitors, active_monitor_id);
        });
        let capturer: Box<dyn FrameCapturer> = Box::new(dxgi_capturer);
        let encoder = Self::build_live_encoder(encoder_config, codec)?;
        let input_injector: Arc<dyn HostInputInjector> = injector;
        Ok((
            capturer,
            encoder,
            input_injector,
            Some(screen_sink),
            Some(layout_sink),
            None,
        ))
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn build_live_media(
        _encoder_config: EncoderConfig,
        _codec: HostCodec,
        _output_index: usize,
        _capture_mode: CaptureMode,
    ) -> Result<SessionMedia> {
        anyhow::bail!("live media is only implemented on Linux and Windows")
    }

    /// Linux follow-seat media: a capture worker per active seat0 session, raw or AV1 frames, uinput.
    #[cfg(target_os = "linux")]
    fn build_follow_seat_media(
        encoder_config: EncoderConfig,
        codec: HostCodec,
        output_index: usize,
        capture_mode: CaptureMode,
        broker_socket: Option<PathBuf>,
    ) -> Result<SessionMedia> {
        let uinput = Arc::new(
            crate::backends::UinputInjector::new(1920, 1080)
                .context("failed to create the /dev/uinput devices")?,
        );
        let layout_target = uinput.clone();
        let layout_sink: LayoutSink = Arc::new(move |monitors, active_monitor_id| {
            layout_target.set_output_layout(monitors, active_monitor_id);
        });
        let command = crate::backends::WorkerCommand::current()?;
        let mut worker = crate::backends::WorkerCapturer::new(command, output_index)
            .with_capture_mode(capture_mode)
            .with_codec(codec)
            .with_layout_sink(layout_sink.clone());
        if let Some(path) = broker_socket {
            worker = worker.with_broker_socket(path);
        }
        let stopper = worker.stopper();
        let capture_stop: CaptureStop = Arc::new(move || stopper.stop());
        let capturer: Box<dyn FrameCapturer> = Box::new(worker);
        let sink_target = uinput.clone();
        let screen_sink: ScreenSink = Arc::new(move |width, height| {
            sink_target.set_screen_size(width, height);
        });
        let encoder = Self::build_live_encoder(encoder_config, codec)?;
        let injector: Arc<dyn HostInputInjector> = uinput;
        Ok((
            capturer,
            encoder,
            injector,
            Some(screen_sink),
            Some(layout_sink),
            Some(capture_stop),
        ))
    }

    /// Windows follow-seat media: a WTS console-session `capture-worker` spawned into the active
    /// interactive session (DXGI capture + `SendInput` over stdin/stdout pipes), encoded with
    /// Media Foundation AV1/H.264.
    #[cfg(target_os = "windows")]
    fn build_follow_seat_media(
        encoder_config: EncoderConfig,
        codec: HostCodec,
        output_index: usize,
        _capture_mode: CaptureMode,
        _broker_socket: Option<PathBuf>,
    ) -> Result<SessionMedia> {
        let command = crate::backends::WindowsWorkerCommand::current()?;
        let worker = crate::backends::WindowsWorkerCapturer::new_with_spawner(
            command,
            output_index,
            Box::new(crate::backends::Win32WtsSpawner),
        )
        .with_codec(codec);
        let stopper = worker.stopper();
        let capture_stop: CaptureStop = Arc::new(move || stopper.stop());
        let input_injector: Arc<dyn HostInputInjector> = worker.input_injector();
        let capturer: Box<dyn FrameCapturer> = Box::new(worker);
        let encoder = Self::build_live_encoder(encoder_config, codec)?;
        Ok((
            capturer,
            encoder,
            input_injector,
            None,
            None,
            Some(capture_stop),
        ))
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn build_follow_seat_media(
        _encoder_config: EncoderConfig,
        _codec: HostCodec,
        _output_index: usize,
        _capture_mode: CaptureMode,
        _broker_socket: Option<PathBuf>,
    ) -> Result<SessionMedia> {
        anyhow::bail!("follow-seat media is only implemented on Linux and Windows")
    }

    /// Returns `true` if the session capture engine is currently active.
    pub fn is_running(&self) -> bool {
        self.is_active.load(Ordering::SeqCst)
    }

    /// Returns a [`watch::Receiver`] that resolves to `true` when [`HostSessionEngine::stop`] is invoked.
    pub fn subscribe_stop(&self) -> watch::Receiver<bool> {
        self.stop_tx.subscribe()
    }

    /// Spawns the main GPU frame capture loop.
    pub async fn run_capture_loop(&self, outgoing_tx: mpsc::Sender<WireMessage>) -> Result<()> {
        self.run_capture_loop_with_video(outgoing_tx.clone(), outgoing_tx)
            .await
    }

    /// Spawns the main GPU frame capture loop (sending video frames to `video_tx` with
    /// non-blocking drop on backpressure).
    ///
    /// Stand-in audio loopback is intentionally not started here until real Opus capture
    /// is implemented (`FEAT-0012`).
    pub async fn run_capture_loop_with_video(
        &self,
        outgoing_tx: mpsc::Sender<WireMessage>,
        video_tx: mpsc::Sender<WireMessage>,
    ) -> Result<()> {
        info!(
            session_id = %self.session_id,
            backend = ?self.backend_type,
            "Starting host frame capture loop"
        );

        self.channel_manager
            .clipboard_handler
            .seed_local_clipboard()
            .await;

        let _monitor = self
            .channel_manager
            .clipboard_handler
            .start_clipboard_monitor(outgoing_tx.clone(), self.subscribe_stop());

        let session_id = self.session_id.clone();
        let is_active = self.is_active.clone();
        let stop_tx = self.stop_tx.clone();
        let mut stop_rx = self.subscribe_stop();
        let capturer = self.capturer.clone();
        let encoder = self.encoder.clone();
        let force_keyframe = self.force_keyframe_flag.clone();
        let frame_interval = self.frame_interval;
        let screen_sink = self.screen_sink.clone();
        let layout_sink = self.layout_sink.clone();
        let output_index = self.output_index;
        let pending_resize = self.pending_resize.clone();

        tokio::spawn(async move {
            let target_frame_duration = frame_interval;
            let mut sent_size = (0u32, 0u32);
            let mut last_sent_monitors: Vec<MonitorInfo> = Vec::new();
            let mut last_captured_display_id: Option<u32> = None;

            // Publish initial authoritative monitor layout before streaming frames.
            let initial_monitors_task = {
                let capturer = capturer.clone();
                tokio::task::spawn_blocking(move || capturer.blocking_lock().enumerate_monitors())
            };
            let initial_monitors = tokio::select! {
                joined = initial_monitors_task => match joined {
                    Ok(Ok(monitors)) => Some(monitors),
                    Ok(Err(err)) => {
                        warn!(
                            session_id = %session_id,
                            error = %err,
                            "Initial enumerate_monitors failed; continuing without initial DisplayLayout"
                        );
                        None
                    }
                    Err(err) => {
                        warn!(
                            session_id = %session_id,
                            error = %err,
                            "Initial enumerate_monitors task failed"
                        );
                        None
                    }
                },
                _ = stop_rx.changed() => None,
            };
            if let Some(monitors) = initial_monitors
                && !monitors.is_empty()
            {
                if let Some(sink) = &layout_sink {
                    let active_id = resolve_captured_monitor_id(
                        &monitors,
                        last_captured_display_id,
                        output_index,
                    );
                    sink(monitors.clone(), active_id);
                }
                let layout_msg = WireMessage::Topology(TopologyMessage::DisplayLayout {
                    monitors: monitors.clone(),
                });
                let sent = tokio::select! {
                    res = outgoing_tx.send(layout_msg) => res.is_ok(),
                    _ = stop_rx.changed() => false,
                };
                if sent {
                    last_sent_monitors = monitors;
                } else {
                    return;
                }
            }

            while is_active.load(Ordering::Relaxed) && !*stop_rx.borrow() {
                let loop_start = Instant::now();

                // Drain latest-wins pending resize request asynchronously off the runtime.
                let next_resize = {
                    let mut slot = pending_resize
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    slot.take()
                };
                if let Some(req) = next_resize {
                    let resize_task = {
                        let capturer = capturer.clone();
                        tokio::task::spawn_blocking(move || {
                            capturer.blocking_lock().apply_resize_request(
                                req.monitor_id,
                                req.width,
                                req.height,
                                req.scale_factor,
                            )
                        })
                    };
                    let resize_res = tokio::select! {
                        joined = resize_task => match joined {
                            Ok(res) => Some(res),
                            Err(err) => {
                                warn!(
                                    session_id = %session_id,
                                    error = %err,
                                    "Resize worker task failed; continuing session"
                                );
                                None
                            }
                        },
                        _ = stop_rx.changed() => break,
                    };
                    match resize_res {
                        Some(Ok(ResizeOutcome::Applied(monitors))) => {
                            force_keyframe.store(true, Ordering::SeqCst);
                            if let Some(sink) = &layout_sink
                                && !monitors.is_empty()
                            {
                                let active_id = resolve_captured_monitor_id(
                                    &monitors,
                                    last_captured_display_id,
                                    output_index,
                                );
                                sink(monitors.clone(), active_id);
                            }
                            let updates = diff_monitor_layouts(&last_sent_monitors, &monitors);
                            let mut channel_open = true;
                            for topo_msg in updates {
                                let sent = tokio::select! {
                                    res = outgoing_tx.send(WireMessage::Topology(topo_msg)) => res.is_ok(),
                                    _ = stop_rx.changed() => {
                                        channel_open = false;
                                        break;
                                    }
                                };
                                if !sent {
                                    channel_open = false;
                                    break;
                                }
                            }
                            if !channel_open {
                                break;
                            }
                            last_sent_monitors = monitors;
                        }
                        Some(Ok(ResizeOutcome::Unsupported(reason))) => {
                            debug!(
                                session_id = %session_id,
                                monitor_id = req.monitor_id,
                                width = req.width,
                                height = req.height,
                                %reason,
                                "Dynamic display resize unsupported by backend; continuing session"
                            );
                        }
                        Some(Err(err)) => {
                            warn!(
                                session_id = %session_id,
                                monitor_id = req.monitor_id,
                                width = req.width,
                                height = req.height,
                                error = %err,
                                "Dynamic display resize failed; continuing session"
                            );
                        }
                        None => {}
                    }
                }

                let capture_task = {
                    let capturer = capturer.clone();
                    tokio::task::spawn_blocking(move || {
                        let started = Instant::now();
                        let mut guard = capturer.blocking_lock();
                        let frame = guard.capture_next_frame();
                        let monitors = if frame.is_ok() {
                            guard.enumerate_monitors().ok()
                        } else {
                            None
                        };
                        (frame, monitors, started.elapsed())
                    })
                };
                let (captured, post_capture_monitors, capture_time) = tokio::select! {
                    joined = capture_task => match joined {
                        Ok(result) => result,
                        Err(e) => {
                            error!(session_id = %session_id, error = %e, "Capture thread failed; stopping session");
                            is_active.store(false, Ordering::SeqCst);
                            let _ = stop_tx.send(true);
                            break;
                        }
                    },
                    _ = stop_rx.changed() => break,
                };
                let captured_frame = match captured {
                    Ok(frame) => frame,
                    Err(e) => {
                        error!(
                            session_id = %session_id,
                            error = %format!("{e:#}"),
                            "Platform FrameCapturer capture_next_frame failed; stopping session"
                        );
                        is_active.store(false, Ordering::SeqCst);
                        let _ = stop_tx.send(true);
                        break;
                    }
                };
                if captured_frame.display_id > 0 {
                    last_captured_display_id = Some(captured_frame.display_id);
                }
                if let Some(monitors) = post_capture_monitors
                    && !monitors.is_empty()
                {
                    let updates = diff_monitor_layouts(&last_sent_monitors, &monitors);
                    if !updates.is_empty() {
                        if let Some(sink) = &layout_sink {
                            let active_id = resolve_captured_monitor_id(
                                &monitors,
                                last_captured_display_id,
                                output_index,
                            );
                            sink(monitors.clone(), active_id);
                        }
                        let mut channel_open = true;
                        for topo_msg in updates {
                            let sent = tokio::select! {
                                res = outgoing_tx.send(WireMessage::Topology(topo_msg)) => res.is_ok(),
                                _ = stop_rx.changed() => {
                                    channel_open = false;
                                    break;
                                }
                            };
                            if !sent {
                                channel_open = false;
                                break;
                            }
                        }
                        if !channel_open {
                            break;
                        }
                        last_sent_monitors = monitors;
                    }
                }

                let need_keyframe = force_keyframe.swap(false, Ordering::SeqCst);

                let encode_task = {
                    let encoder = encoder.clone();
                    tokio::task::spawn_blocking(move || {
                        let started = Instant::now();
                        let mut encoder = encoder.blocking_lock();
                        let encoded = encoder.encode_optional(&captured_frame, need_keyframe);
                        (encoded, started.elapsed())
                    })
                };
                let (encoded, encode_time) = tokio::select! {
                    joined = encode_task => match joined {
                        Ok(result) => result,
                        Err(join_err) => {
                            error!(session_id = %session_id, error = %join_err, "Encode thread failed; stopping session");
                            is_active.store(false, Ordering::SeqCst);
                            let _ = stop_tx.send(true);
                            break;
                        }
                    },
                    _ = stop_rx.changed() => break,
                };
                match encoded {
                    Ok(Some(video_msg)) => {
                        if let Some(sink) = &screen_sink
                            && (video_msg.width, video_msg.height) != sent_size
                        {
                            sent_size = (video_msg.width, video_msg.height);
                            sink(sent_size.0, sent_size.1);
                        }
                        let payload_bytes = video_msg.payload.len();
                        let enqueue_started = Instant::now();
                        match video_tx.try_send(WireMessage::Video(video_msg)) {
                            Ok(()) => {
                                debug!(
                                    session_id = %session_id,
                                    capture_ms = capture_time.as_millis() as u64,
                                    encode_ms = encode_time.as_millis() as u64,
                                    enqueue_ms = enqueue_started.elapsed().as_millis() as u64,
                                    payload_bytes,
                                    "Frame timing"
                                );
                            }
                            Err(mpsc::error::TrySendError::Full(dropped)) => {
                                let rearm_keyframe = need_keyframe
                                    || matches!(
                                        dropped,
                                        WireMessage::Video(ref frame)
                                            if frame.is_keyframe
                                                || frame.codec != VideoCodec::RawBgra
                                    );
                                if rearm_keyframe {
                                    force_keyframe.store(true, Ordering::SeqCst);
                                }
                                debug!(
                                    session_id = %session_id,
                                    "Dropping video frame; outbound video queue full"
                                );
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                error!("Outgoing transport channel closed; exiting capture loop");
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        debug!(
                            session_id = %session_id,
                            capture_ms = capture_time.as_millis() as u64,
                            encode_ms = encode_time.as_millis() as u64,
                            "Video encoder buffered input frame; awaiting more input"
                        );
                    }
                    Err(e) => {
                        error!(error = %e, "Video frame encoding failed");
                    }
                }

                let elapsed = loop_start.elapsed();
                if elapsed < target_frame_duration {
                    tokio::select! {
                        _ = tokio::time::sleep(target_frame_duration - elapsed) => {}
                        _ = stop_rx.changed() => break,
                    }
                }
            }
        });

        Ok(())
    }

    /// Handles incoming wire messages from the remote client (input injection, adaptive control, and virtual channels).
    pub async fn handle_incoming_wire_message(&self, msg: WireMessage) -> Result<()> {
        match msg {
            WireMessage::Input(input_event) => {
                self.input_injector.inject_input(&input_event)?;
            }
            WireMessage::Control(ctrl) => match ctrl {
                ControlMessage::FrameAck {
                    frame_id,
                    monitor_id,
                    render_delay_us,
                } => {
                    self.last_acked_frame_id.store(frame_id, Ordering::SeqCst);
                    debug!(
                        frame_id,
                        monitor_id, render_delay_us, "Processed client FrameAck"
                    );
                }
                ControlMessage::LossReport { missing_frames } => {
                    warn!(
                        missing = missing_frames.len(),
                        first = ?missing_frames.first(),
                        last = ?missing_frames.last(),
                        "Client reported packet loss; triggering instant keyframe"
                    );
                    self.force_keyframe_flag.store(true, Ordering::SeqCst);
                }
                ControlMessage::BandwidthEstimate {
                    bytes_per_sec,
                    rtt_ms,
                    ..
                } => {
                    let bitrate_kbps = bitrate_kbps_from_bytes_per_sec(bytes_per_sec);
                    debug!(
                        bitrate_kbps,
                        rtt_ms, "Updating encoder bitrate from network feedback"
                    );
                    let mut enc = self.encoder.lock().await;
                    let _ = enc.update_bitrate(bitrate_kbps);
                }
                ControlMessage::Disconnect { reason } => {
                    info!(
                        session_id = %self.session_id,
                        %reason,
                        "Client requested session disconnect"
                    );
                    self.stop();
                }
            },
            WireMessage::Channel(channel_msg) => {
                self.channel_manager
                    .route_channel_message(channel_msg)
                    .await?;
            }
            WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id,
                width,
                height,
                scale_factor,
            }) => match validate_and_normalize_resize_request(width, height, scale_factor) {
                Ok((validated_width, validated_height, normalized_scale)) => {
                    let mut slot = self
                        .pending_resize
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    *slot = Some(PendingResizeRequest {
                        monitor_id,
                        width: validated_width,
                        height: validated_height,
                        scale_factor: normalized_scale,
                    });
                    debug!(
                        session_id = %self.session_id,
                        monitor_id,
                        width = validated_width,
                        height = validated_height,
                        scale_factor = normalized_scale,
                        "Queued non-blocking client ResizeRequest"
                    );
                }
                Err(err) => {
                    warn!(
                        session_id = %self.session_id,
                        monitor_id,
                        width,
                        height,
                        scale_factor,
                        error = %err,
                        "Ignoring invalid client ResizeRequest"
                    );
                }
            },
            WireMessage::Topology(_) => {}
            _ => {}
        }
        Ok(())
    }

    /// Stops both the video frame capture loop and the audio loopback capture task.
    pub fn stop(&self) {
        self.is_active.store(false, Ordering::SeqCst);
        let _ = self.stop_tx.send(true);
        if let Some(capture_stop) = &self.capture_stop {
            capture_stop();
        }
        self.audio_capturer.stop();
        info!(session_id = %self.session_id, "Host session stopped");
    }
}

fn bitrate_kbps_from_bytes_per_sec(bytes_per_sec: u64) -> u32 {
    u32::try_from(bytes_per_sec.saturating_mul(8) / 1000).unwrap_or(u32::MAX)
}

/// Encodes and transmits an outbound `WireMessage::Channel` over a QUIC bidirectional stream.
///
/// Local wire-encoding errors (for example, `FrameTooLarge`) are logged and dropped without
/// opening a stream or terminating the session, while QUIC transport errors remain fatal.
pub(crate) async fn send_outbound_channel_message(
    conn: &QuicConnectionManager,
    session_id: &str,
    msg: &WireMessage,
) -> Result<()> {
    let framed = match perigee_protocol::encode_length_prefixed(msg) {
        Ok(framed) => framed,
        Err(err) => {
            warn!(
                session_id = %session_id,
                error = %err,
                "Dropping unencodable outbound virtual channel message"
            );
            return Ok(());
        }
    };
    let (mut send, _recv) = conn.open_bidirectional_stream().await?;
    send.write_all(&framed).await?;
    send.finish()?;
    conn.metrics
        .bytes_sent
        .fetch_add(framed.len() as u64, Ordering::Relaxed);
    Ok(())
}

/// Pumps outbound control/audio (`outgoing_rx`) and video (`video_rx`) messages through `send`
/// until both channels close, `stop_rx` signals shutdown, `is_running` becomes false, or `send`
/// returns an error. Closing one channel does not stop delivery from the other.
pub(crate) async fn pump_outbound_channels<F, Fut>(
    mut outgoing_rx: mpsc::Receiver<WireMessage>,
    mut video_rx: mpsc::Receiver<WireMessage>,
    mut stop_rx: watch::Receiver<bool>,
    is_running: impl Fn() -> bool,
    mut send: F,
) -> Result<()>
where
    F: FnMut(WireMessage) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let mut outgoing_open = true;
    let mut video_open = true;

    while is_running() && !*stop_rx.borrow() && (outgoing_open || video_open) {
        let msg = tokio::select! {
            msg = outgoing_rx.recv(), if outgoing_open => match msg {
                Some(msg) => msg,
                None => {
                    outgoing_open = false;
                    continue;
                }
            },
            msg = video_rx.recv(), if video_open => match msg {
                Some(msg) => msg,
                None => {
                    video_open = false;
                    continue;
                }
            },
            _ = stop_rx.changed() => break,
        };
        if !is_running() {
            break;
        }
        send(msg).await?;
    }

    Ok(())
}

/// How long a newly connected client has to send its `ClientHello` before the host closes the
/// connection.
pub const CLIENT_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

type ChannelManagerFactory = Arc<dyn Fn() -> Arc<VirtualChannelManager> + Send + Sync>;

/// Pre-bound TCP listener and host identity/config directory for the embedded pairing service.
pub(crate) struct EmbeddedPairingBinding {
    pub(crate) listener: std::net::TcpListener,
    pub(crate) identity: Arc<NodeIdentity>,
    pub(crate) config_dir: PathBuf,
}

/// Elevated Host Daemon Service Background Manager (`systemd`, Windows Service, macOS `launchd`)
pub struct PerigeeHostDaemon {
    pub host_name: String,
    pub backend: CaptureBackendType,
    pub runtime_env: RuntimeEnvironment,
    pub active_sessions: Arc<Mutex<Vec<Arc<HostSessionEngine>>>>,
    pub client_hello_timeout: Duration,
    /// Media backends for new sessions; [`MediaMode::StandIn`] unless `bind_host` sets it.
    pub media: MediaMode,
    /// Video codec for new sessions; [`HostCodec::Raw`] unless configured via [`Self::with_codec`].
    pub codec: HostCodec,
    /// Wayland output index for live/follow-seat sessions; `0` unless configured via
    /// [`Self::with_output_index`].
    output_index: usize,
    /// Wayland capture mode for live/follow-seat sessions; [`CaptureMode::Auto`] unless
    /// configured via [`Self::with_capture_mode`].
    capture_mode: CaptureMode,
    /// Optional `capture-broker` Unix socket path for `follow-seat` sessions; `None` unless
    /// configured via [`Self::with_broker_socket`].
    broker_socket: Option<PathBuf>,
    /// Optional factory for constructing per-session [`VirtualChannelManager`] instances.
    channel_manager_factory: std::sync::Mutex<Option<ChannelManagerFactory>>,
    /// Bound address of the embedded pairing listener, if enabled by `bind_host`.
    pairing_addr: Option<SocketAddr>,
    /// Takeable embedded pairing listener & config consumed once by `run_host`.
    pairing_binding: std::sync::Mutex<Option<EmbeddedPairingBinding>>,
    /// Optional OS credential verifier used by the embedded pairing service.
    os_authenticator: std::sync::Mutex<Option<Arc<dyn OsAuthenticator>>>,
}

impl PerigeeHostDaemon {
    /// Creates a new [`PerigeeHostDaemon`].
    pub fn new(host_name: String, backend: CaptureBackendType) -> Self {
        let runtime_env = RuntimeEnvironment::detect();
        info!(
            host_name = %host_name,
            backend = ?backend,
            platform = ?runtime_env.platform,
            is_cosmic = runtime_env.is_cosmic_desktop,
            "Initializing elevated Perigee Host Daemon Service"
        );
        Self {
            host_name,
            backend,
            runtime_env,
            active_sessions: Arc::new(Mutex::new(Vec::new())),
            client_hello_timeout: CLIENT_HELLO_TIMEOUT,
            media: MediaMode::StandIn,
            codec: HostCodec::Raw,
            output_index: 0,
            capture_mode: CaptureMode::Auto,
            broker_socket: None,
            channel_manager_factory: std::sync::Mutex::new(None),
            pairing_addr: None,
            pairing_binding: std::sync::Mutex::new(None),
            os_authenticator: std::sync::Mutex::new(None),
        }
    }

    /// Attaches a pre-bound embedded pairing listener and optional OS authenticator to the daemon.
    pub(crate) fn with_embedded_pairing(
        mut self,
        addr: SocketAddr,
        binding: EmbeddedPairingBinding,
        os_auth: Option<Arc<dyn OsAuthenticator>>,
    ) -> Self {
        self.pairing_addr = Some(addr);
        *self
            .pairing_binding
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(binding);
        *self
            .os_authenticator
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = os_auth;
        self
    }

    /// Returns the local TCP socket address of the embedded pairing listener, if enabled.
    pub fn pairing_addr(&self) -> Option<SocketAddr> {
        self.pairing_addr
    }

    /// Overrides (or disables, with `None`) the OS credential authenticator used by the
    /// embedded pairing service before [`crate::run_host`] starts serving.
    pub fn set_os_authenticator(&self, auth: Option<Arc<dyn OsAuthenticator>>) {
        let mut slot = self
            .os_authenticator
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = auth;
    }

    /// Takes the pre-bound embedded pairing listener and current OS authenticator for `run_host`.
    pub(crate) fn take_pairing_binding(
        &self,
    ) -> Option<(EmbeddedPairingBinding, Option<Arc<dyn OsAuthenticator>>)> {
        let binding = self
            .pairing_binding
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()?;
        let os_auth = self
            .os_authenticator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Some((binding, os_auth))
    }

    /// Configures a factory used to construct the [`VirtualChannelManager`] for each newly
    /// provisioned session (for example, to inject an isolated in-memory clipboard backend
    /// with a custom poll interval in loopback tests).
    pub fn set_channel_manager_factory(
        &self,
        factory: impl Fn() -> Arc<VirtualChannelManager> + Send + Sync + 'static,
    ) {
        let mut slot = self
            .channel_manager_factory
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = Some(Arc::new(factory));
    }

    /// Configures the video codec used for newly provisioned sessions.
    pub fn with_codec(mut self, codec: HostCodec) -> Self {
        self.codec = codec;
        self
    }

    /// Configures the Wayland output index used for newly provisioned live/follow-seat sessions.
    pub fn with_output_index(mut self, output_index: usize) -> Self {
        self.output_index = output_index;
        self
    }

    /// Returns the configured Wayland output index.
    pub fn output_index(&self) -> usize {
        self.output_index
    }

    /// Configures the Wayland capture mode used for newly provisioned live/follow-seat sessions.
    pub fn with_capture_mode(mut self, capture_mode: CaptureMode) -> Self {
        self.capture_mode = capture_mode;
        self
    }

    /// Returns the configured Wayland capture mode.
    pub fn capture_mode(&self) -> CaptureMode {
        self.capture_mode
    }

    /// Configures an optional `capture-broker` Unix socket path for `follow-seat` sessions.
    pub fn with_broker_socket(mut self, path: Option<PathBuf>) -> Self {
        self.broker_socket = path;
        self
    }

    /// Returns the configured `capture-broker` Unix socket path, if any.
    pub fn broker_socket(&self) -> Option<&Path> {
        self.broker_socket.as_deref()
    }

    /// Auto-detects operating system backend (Wayland/COSMIC, X11 fallback, DXGI, or ScreenCaptureKit).
    pub fn auto_detect_backend() -> CaptureBackendType {
        if cfg!(target_os = "macos") {
            CaptureBackendType::MacOsScreenCaptureKit
        } else if cfg!(target_os = "windows") {
            CaptureBackendType::WindowsDxgi
        } else {
            let env = RuntimeEnvironment::detect();
            if env.is_wayland || env.is_cosmic_desktop {
                CaptureBackendType::WaylandPipeWire
            } else if std::env::var("DISPLAY").is_ok() {
                CaptureBackendType::X11Fallback
            } else {
                CaptureBackendType::WaylandPipeWire
            }
        }
    }

    /// Validates a client's opening `ClientHello` and returns a new session ID. The peer has
    /// already been authenticated by mutual TLS before this runs.
    pub async fn handle_handshake(&self, handshake: HandshakeMessage) -> Result<String> {
        info!(
            client_hello = ?handshake,
            "Processing incoming client session handshake"
        );

        match handshake {
            HandshakeMessage::ClientHello {
                protocol_version,
                client_id,
                supported_codecs,
                ..
            } => {
                if protocol_version == 0 {
                    bail!("Unsupported Perigee protocol version 0");
                }
                if client_id.trim().is_empty() {
                    bail!("ClientHello client_id must not be empty");
                }
                if supported_codecs.is_empty() {
                    bail!("ClientHello must advertise at least one VideoCodec");
                }
                Ok(uuid::Uuid::new_v4().to_string())
            }
            _ => bail!("Expected ClientHello as the first session handshake message"),
        }
    }

    /// Provisions and registers a new [`HostSessionEngine`] in `active_sessions`.
    pub async fn provision_session(
        &self,
        session_id: String,
        encoder_config: EncoderConfig,
    ) -> Result<Arc<HostSessionEngine>> {
        self.provision_session_with_codec(session_id, encoder_config, self.codec)
            .await
    }

    async fn provision_session_with_codec(
        &self,
        session_id: String,
        encoder_config: EncoderConfig,
        codec: HostCodec,
    ) -> Result<Arc<HostSessionEngine>> {
        let channel_manager = self
            .channel_manager_factory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(|factory| factory());
        let session = Arc::new(HostSessionEngine::with_session_options(
            session_id,
            self.backend,
            encoder_config,
            SessionBuildOptions {
                media: self.media,
                codec,
                output_index: self.output_index,
                capture_mode: self.capture_mode,
                broker_socket: self.broker_socket.clone(),
                channel_manager,
            },
        )?);
        let mut sessions = self.active_sessions.lock().await;
        sessions.push(session.clone());
        Ok(session)
    }

    /// Looks up an active [`HostSessionEngine`] by `session_id`.
    pub async fn get_session(&self, session_id: &str) -> Option<Arc<HostSessionEngine>> {
        let sessions = self.active_sessions.lock().await;
        sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .cloned()
    }

    /// Stops and removes the session matching `session_id`, returning `true` if found.
    pub async fn terminate_session(&self, session_id: &str) -> bool {
        let mut sessions = self.active_sessions.lock().await;
        if let Some(pos) = sessions.iter().position(|s| s.session_id == session_id) {
            let removed = sessions.remove(pos);
            removed.stop();
            true
        } else {
            false
        }
    }

    /// Returns the number of currently registered active sessions.
    pub async fn active_session_count(&self) -> usize {
        self.active_sessions.lock().await.len()
    }

    /// Stops and clears all active sessions managed by the daemon.
    pub async fn shutdown_all_sessions(&self) {
        let mut sessions = self.active_sessions.lock().await;
        for session in sessions.drain(..) {
            session.stop();
        }
    }

    async fn send_auth_failure_and_retain(conn: Arc<QuicConnectionManager>, error_message: String) {
        let _ = conn
            .send_uni_message(&WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: false,
                session_token: None,
                error_message: Some(error_message),
            }))
            .await;
        // Retain `conn` briefly so `quinn::Connection::drop` does not transmit
        // `CONNECTION_CLOSE` before the peer reads the finished `AuthResponse` stream.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(conn);
        });
    }

    /// Serves an incoming [`QuicConnectionManager`] connection:
    /// 1. Validates the client's `ClientHello` (the peer is already authenticated by mutual TLS)
    ///    and replies with [`HandshakeMessage::AuthResponse`].
    /// 2. Provisions a new [`HostSessionEngine`] and [`VirtualChannelManager`].
    /// 3. Starts [`HostSessionEngine::run_capture_loop`] and pumps outbound video/audio frames over
    ///    QUIC streams.
    /// 4. Routes inbound QUIC datagrams, unidirectional streams, and bidirectional streams to
    ///    [`HostSessionEngine::handle_incoming_wire_message`] and [`VirtualChannelManager`].
    /// 5. Removes the session from the registry and closes the connection when the session stops or the peer disconnects.
    pub async fn serve_connection(
        &self,
        conn: impl Into<Arc<QuicConnectionManager>>,
    ) -> Result<Arc<HostSessionEngine>> {
        let conn: Arc<QuicConnectionManager> = conn.into();

        let initial_wire =
            match tokio::time::timeout(self.client_hello_timeout, conn.recv_uni_message()).await {
                Ok(result) => result
                    .context("Failed to receive initial handshake message over QUIC stream")?,
                Err(_) => {
                    conn.connection.close(0u32.into(), b"no ClientHello");
                    bail!(
                        "client sent no ClientHello within {:?}",
                        self.client_hello_timeout
                    );
                }
            };

        let WireMessage::Handshake(handshake) = initial_wire else {
            bail!(
                "Expected initial WireMessage::Handshake on QUIC connection, got {initial_wire:?}"
            );
        };

        let client_supported_codecs = match &handshake {
            HandshakeMessage::ClientHello {
                supported_codecs, ..
            } => supported_codecs.clone(),
            _ => Vec::new(),
        };

        let session_id = match self.handle_handshake(handshake).await {
            Ok(id) => id,
            Err(e) => {
                Self::send_auth_failure_and_retain(conn, format!("{e:#}")).await;
                return Err(e);
            }
        };

        let (session_codec, wire_codec) = if self.media == MediaMode::StandIn
            && self.codec == HostCodec::Raw
        {
            let preferred = client_supported_codecs
                .first()
                .copied()
                .unwrap_or(VideoCodec::AV1);
            (HostCodec::Raw, preferred)
        } else {
            let host_codecs = host_offered_video_codecs(self.media, self.codec);
            match perigee_protocol::negotiate_video_codec(&host_codecs, &client_supported_codecs) {
                Some(VideoCodec::AV1) => (HostCodec::Av1, VideoCodec::AV1),
                Some(VideoCodec::H264) => (HostCodec::H264, VideoCodec::H264),
                Some(other) => {
                    let err_msg = format!(
                        "Unsupported negotiated video codec {other:?} for host mode {:?}/{:?}",
                        self.media, self.codec
                    );
                    Self::send_auth_failure_and_retain(conn, err_msg.clone()).await;
                    bail!("{err_msg}");
                }
                None => {
                    let err_msg = format!(
                        "No compatible video codec between host {host_codecs:?} and client {client_supported_codecs:?}"
                    );
                    Self::send_auth_failure_and_retain(conn, err_msg.clone()).await;
                    bail!("{err_msg}");
                }
            }
        };

        info!(
            session_id = %session_id,
            remote = %conn.connection.remote_address(),
            negotiated_codec = ?wire_codec,
            peer_node_key = %conn
                .peer_node_key()
                .map(|key| node_key_to_hex(&key))
                .unwrap_or_else(|| "missing".to_string()),
            "Admitted client session"
        );

        let encoder_config = EncoderConfig {
            codec: wire_codec,
            ..EncoderConfig::default()
        };
        let session = match self
            .provision_session_with_codec(session_id.clone(), encoder_config, session_codec)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                Self::send_auth_failure_and_retain(conn, format!("{e:#}")).await;
                return Err(e);
            }
        };

        if let Err(e) = conn
            .send_uni_message(&WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                session_token: Some(session_id.clone()),
                error_message: None,
            }))
            .await
        {
            self.terminate_session(&session_id).await;
            return Err(e.context("Failed to send HandshakeMessage::AuthResponse over QUIC stream"));
        }

        let (outgoing_tx, outgoing_rx) = mpsc::channel::<WireMessage>(256);
        let (video_tx, video_rx) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);
        if let Err(e) = session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
        {
            self.terminate_session(&session_id).await;
            return Err(e);
        }

        // Task 1: Pump outbound video/audio/channel frames over QUIC streams
        let conn_outbound = conn.clone();
        let session_outbound = session.clone();
        let stop_outbound = session.subscribe_stop();
        tokio::spawn(async move {
            let session_running = session_outbound.clone();
            let session_send = session_outbound.clone();
            if let Err(e) = pump_outbound_channels(
                outgoing_rx,
                video_rx,
                stop_outbound,
                move || session_running.is_running(),
                move |msg| {
                    let conn_outbound = conn_outbound.clone();
                    let session_id = session_send.session_id.clone();
                    async move {
                        match &msg {
                            WireMessage::Input(_)
                            | WireMessage::Control(ControlMessage::FrameAck { .. }) => {
                                conn_outbound.send_datagram(&msg)
                            }
                            WireMessage::Channel(_) => {
                                send_outbound_channel_message(&conn_outbound, &session_id, &msg)
                                    .await
                            }
                            WireMessage::Video(video) => {
                                let send_started = Instant::now();
                                let res = conn_outbound.send_uni_message(&msg).await;
                                if res.is_ok() {
                                    debug!(
                                        session_id = %session_id,
                                        frame_id = video.frame_id,
                                        payload_bytes = video.payload.len(),
                                        net_send_ms = send_started.elapsed().as_millis() as u64,
                                        "Video frame sent"
                                    );
                                }
                                res
                            }
                            _ => conn_outbound.send_uni_message(&msg).await,
                        }
                    }
                },
            )
            .await
            {
                debug!(
                    session_id = %session_outbound.session_id,
                    error = %e,
                    "Outbound QUIC stream pump terminated"
                );
                session_outbound.stop();
            }
        });

        // Task 2: Route inbound QUIC datagrams to handle_incoming_wire_message and VirtualChannelManager
        let conn_dgram = conn.clone();
        let session_dgram = session.clone();
        let channel_mgr_dgram = session.channel_manager.clone();
        let mut stop_dgram = session.subscribe_stop();
        tokio::spawn(async move {
            while session_dgram.is_running() && !*stop_dgram.borrow() {
                let recv_res = tokio::select! {
                    res = conn_dgram.recv_datagram() => res,
                    _ = stop_dgram.changed() => break,
                };
                match recv_res {
                    Ok(WireMessage::Channel(vc)) => {
                        if let Err(e) = channel_mgr_dgram.route_channel_message(vc).await {
                            warn!(
                                session_id = %session_dgram.session_id,
                                error = %e,
                                "Failed to route inbound datagram virtual channel message"
                            );
                        }
                    }
                    Ok(msg) => {
                        if let Err(e) = session_dgram.handle_incoming_wire_message(msg).await {
                            warn!(
                                session_id = %session_dgram.session_id,
                                error = %e,
                                "Failed to process inbound QUIC datagram message"
                            );
                        }
                    }
                    Err(e) => {
                        if conn_dgram.connection.close_reason().is_some() {
                            debug!(
                                session_id = %session_dgram.session_id,
                                error = %e,
                                "Inbound QUIC datagram receiver loop ended"
                            );
                            session_dgram.stop();
                            break;
                        }
                        debug!(
                            session_id = %session_dgram.session_id,
                            error = %e,
                            "Failed to decode inbound QUIC datagram message"
                        );
                    }
                }
            }
        });

        // Task 3: Route inbound QUIC unidirectional streams to handle_incoming_wire_message and VirtualChannelManager
        let conn_uni = conn.clone();
        let session_uni = session.clone();
        let channel_mgr_uni = session.channel_manager.clone();
        let mut stop_uni = session.subscribe_stop();
        tokio::spawn(async move {
            while session_uni.is_running() && !*stop_uni.borrow() {
                let recv_res = tokio::select! {
                    res = conn_uni.recv_uni_message() => res,
                    _ = stop_uni.changed() => break,
                };
                match recv_res {
                    Ok(WireMessage::Channel(vc)) => {
                        if let Err(e) = channel_mgr_uni.route_channel_message(vc).await {
                            warn!(
                                session_id = %session_uni.session_id,
                                error = %e,
                                "Failed to route inbound stream virtual channel message"
                            );
                        }
                    }
                    Ok(msg) => {
                        if let Err(e) = session_uni.handle_incoming_wire_message(msg).await {
                            warn!(
                                session_id = %session_uni.session_id,
                                error = %e,
                                "Failed to process inbound QUIC unidirectional stream message"
                            );
                        }
                    }
                    Err(e) => {
                        debug!(
                            session_id = %session_uni.session_id,
                            error = %e,
                            "Inbound QUIC unidirectional stream receiver loop ended"
                        );
                        session_uni.stop();
                        break;
                    }
                }
            }
        });

        // Task 4: Route inbound QUIC bidirectional streams (e.g., SimplyTransfer / Clipboard)
        let conn_bi = conn.clone();
        let session_bi = session.clone();
        let channel_mgr_bi = session.channel_manager.clone();
        let mut stop_bi = session.subscribe_stop();
        tokio::spawn(async move {
            while session_bi.is_running() && !*stop_bi.borrow() {
                let accept_res = tokio::select! {
                    res = conn_bi.connection.accept_bi() => res,
                    _ = stop_bi.changed() => break,
                };
                let (mut send_stream, mut recv_stream) = match accept_res {
                    Ok(streams) => streams,
                    Err(e) => {
                        if conn_bi.connection.close_reason().is_some() {
                            debug!(
                                session_id = %session_bi.session_id,
                                error = %e,
                                "Inbound QUIC bidirectional stream receiver loop ended"
                            );
                            session_bi.stop();
                            break;
                        }
                        debug!(
                            session_id = %session_bi.session_id,
                            error = %e,
                            "Failed to accept inbound QUIC bidirectional stream"
                        );
                        continue;
                    }
                };
                let data = match recv_stream
                    .read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4)
                    .await
                {
                    Ok(data) => data,
                    Err(e) => {
                        if conn_bi.connection.close_reason().is_some() {
                            debug!(
                                session_id = %session_bi.session_id,
                                error = %e,
                                "Inbound QUIC bidirectional stream read ended due to connection close"
                            );
                            session_bi.stop();
                            break;
                        }
                        debug!(
                            session_id = %session_bi.session_id,
                            error = %e,
                            "Failed to read inbound QUIC bidirectional stream"
                        );
                        continue;
                    }
                };
                conn_bi
                    .metrics
                    .bytes_received
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
                match decode_length_prefixed(&data) {
                    Ok(WireMessage::Channel(vc)) => {
                        if let Err(e) = channel_mgr_bi.route_channel_message(vc).await {
                            warn!(
                                session_id = %session_bi.session_id,
                                error = %e,
                                "Failed to route inbound bidirectional stream virtual channel message"
                            );
                        } else {
                            let _ = send_stream.finish();
                        }
                    }
                    Ok(msg) => {
                        if let Err(e) = session_bi.handle_incoming_wire_message(msg).await {
                            warn!(
                                session_id = %session_bi.session_id,
                                error = %e,
                                "Failed to process inbound QUIC bidirectional stream message"
                            );
                        } else {
                            let _ = send_stream.finish();
                        }
                    }
                    Err(e) => {
                        if conn_bi.connection.close_reason().is_some() {
                            session_bi.stop();
                            break;
                        }
                        debug!(
                            session_id = %session_bi.session_id,
                            error = %e,
                            "Failed to decode inbound QUIC bidirectional stream message"
                        );
                    }
                }
            }
        });

        let active_sessions_reaper = Arc::clone(&self.active_sessions);
        let session_reaper = session.clone();
        let mut stop_reaper = session.subscribe_stop();
        let conn_reaper = conn;
        tokio::spawn(async move {
            let ended_by = tokio::select! {
                _ = stop_reaper.wait_for(|&stopped| stopped) => "host session stop",
                _ = conn_reaper.connection.closed() => "peer connection close",
            };
            session_reaper.stop();
            {
                let mut sessions = active_sessions_reaper.lock().await;
                sessions.retain(|s| s.session_id != session_reaper.session_id);
            }
            conn_reaper.connection.close(0u32.into(), b"session ended");
            info!(
                session_id = %session_reaper.session_id,
                ended_by,
                "Reaped stopped session and closed QUIC connection"
            );
        });

        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CapturedFrame;
    use anyhow::anyhow;
    use perigee_channels::{ClipboardChannelHandler, ClipboardContent, MemoryClipboardHandle};
    use perigee_net::{
        LoopbackPeers, QuicClientTransport, QuicServerListener, QuicTransportConfig,
    };
    use perigee_protocol::{
        ClipboardPayload, ElementState, InputEvent, MonitorInfo, MouseButtonCode,
        VirtualChannelMessage, encode_length_prefixed,
    };

    struct FailingCapturer;

    impl FrameCapturer for FailingCapturer {
        fn backend_type(&self) -> CaptureBackendType {
            CaptureBackendType::WaylandPipeWire
        }

        fn is_live_display(&self) -> bool {
            false
        }

        fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
            Ok(vec![])
        }

        fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
            Err(anyhow!("boom"))
        }
    }

    #[tokio::test]
    async fn test_capture_error_stops_session() {
        let session = HostSessionEngine::new(
            "failing-cap-test".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
        )
        .expect("HostSessionEngine::new should succeed");
        *session.capturer.lock().await = Box::new(FailingCapturer);

        let (tx, mut rx) = mpsc::channel(16);
        session.run_capture_loop(tx).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            while session.is_running() || !*session.subscribe_stop().borrow() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for failing capture to stop session");

        assert!(!session.is_running());
        assert!(*session.subscribe_stop().borrow());
        session.stop();

        while let Ok(msg) = rx.try_recv() {
            if let WireMessage::Video(v) = msg {
                assert!(
                    !(v.width == 2560 && v.height == 1440),
                    "Should not receive a fallback 2560x1440 video frame from failing capturer"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_run_capture_loop_across_platform_frame_capturers() {
        let backends = [
            CaptureBackendType::WaylandPipeWire,
            CaptureBackendType::X11Fallback,
            CaptureBackendType::MacOsScreenCaptureKit,
            CaptureBackendType::WindowsDxgi,
        ];

        for backend in backends {
            let engine = HostSessionEngine::new(
                format!("cap-test-{backend:?}"),
                backend,
                EncoderConfig {
                    width: 1920,
                    height: 1080,
                    ..EncoderConfig::default()
                },
            )
            .expect("HostSessionEngine::new should succeed");
            let (actual_backend, monitors) = {
                let cap = engine.capturer.lock().await;
                (cap.backend_type(), cap.enumerate_monitors().unwrap())
            };
            assert_eq!(actual_backend, backend);
            assert!(monitors[0].width >= 1);
            assert!(monitors[0].height >= 1);

            let (tx, mut rx) = mpsc::channel(16);
            engine.run_capture_loop(tx).await.unwrap();

            let first_msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("Timed out waiting for initial DisplayLayout")
                .expect("Capture channel closed");
            match first_msg {
                WireMessage::Topology(TopologyMessage::DisplayLayout {
                    monitors: initial_monitors,
                }) => {
                    assert_eq!(initial_monitors, monitors);
                }
                other => {
                    panic!("Expected initial TopologyMessage::DisplayLayout, got {other:?}")
                }
            }

            let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("Timed out waiting for captured frame")
                .expect("Capture channel closed");

            match msg {
                WireMessage::Video(v) => {
                    assert_eq!(v.width, monitors[0].width);
                    assert_eq!(v.height, monitors[0].height);
                    assert!(v.is_keyframe);
                }
                other => panic!("Unexpected wire message from capture loop: {other:?}"),
            }

            engine.stop();
            assert!(!engine.is_running());
        }
    }

    #[tokio::test]
    async fn test_serve_connection_over_loopback_quic() {
        let peers = LoopbackPeers::generate().unwrap();
        let client_key = peers.client.public_key();
        let daemon = Arc::new(PerigeeHostDaemon::new(
            "loopback-host-daemon".to_string(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();
        let expected_cert_sha256 = listener.server_cert_sha256;

        let daemon_server = daemon.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = listener
                .accept()
                .await
                .expect("Server failed to accept QUIC connection");
            assert_eq!(server_conn.peer_node_key(), Some(client_key));
            let session = daemon_server
                .serve_connection(server_conn)
                .await
                .expect("serve_connection should succeed for a valid ClientHello");
            (listener, session)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect to QUIC listener");

        let peer_cert_sha256 = client_conn
            .peer_cert_sha256()
            .expect("Client should capture server TLS 1.3 leaf cert SHA-256");
        assert_eq!(peer_cert_sha256, expected_cert_sha256);

        // 1. Send ClientHello (the connection is already authenticated by mutual TLS)
        let hello = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "loopback-quic-client".to_string(),
            client_name: "Loopback Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };

        client_conn
            .send_uni_message(&WireMessage::Handshake(hello))
            .await
            .expect("Client failed to send ClientHello");

        // 2. Receive AuthResponse from serve_connection
        let auth_resp_wire =
            tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for AuthResponse")
                .expect("Failed to receive AuthResponse");
        let WireMessage::Handshake(HandshakeMessage::AuthResponse {
            success: true,
            session_token: Some(session_token),
            ..
        }) = auth_resp_wire
        else {
            panic!("Expected successful AuthResponse, got {auth_resp_wire:?}");
        };
        assert!(!session_token.is_empty());

        let (_listener, session) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("Server task timed out")
            .expect("Server task panicked");
        assert_eq!(session.session_id, session_token);
        assert_eq!(daemon.active_session_count().await, 1);

        // 3. Receive outbound Video frames pumped over QUIC unidirectional streams and verify zero unsolicited Audio
        let mut video_frames = 0usize;
        let mut saw_initial_layout = false;
        let media_deadline = Instant::now() + Duration::from_secs(5);
        while video_frames < 3 {
            let remaining = media_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for 3 outbound VideoFrameMessages (saw {video_frames})"
            );
            let msg = tokio::time::timeout(remaining, client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for outbound media stream")
                .expect("Failed to read outbound media stream");
            match msg {
                WireMessage::Video(v) => {
                    assert_eq!(v.width, STANDIN_FRAME_WIDTH);
                    assert_eq!(v.height, STANDIN_FRAME_HEIGHT);
                    assert_eq!(v.codec, VideoCodec::RawBgra);
                    assert_eq!(v.payload.len(), (v.stride as usize) * (v.height as usize));
                    video_frames += 1;
                }
                WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) => {
                    assert_eq!(monitors.len(), 1);
                    assert_eq!(monitors[0].width, STANDIN_FRAME_WIDTH);
                    assert_eq!(monitors[0].height, STANDIN_FRAME_HEIGHT);
                    saw_initial_layout = true;
                }
                WireMessage::Audio(a) => {
                    panic!("Unexpected unsolicited WireMessage::Audio over QUIC stream: {a:?}");
                }
                _ => {}
            }
        }
        assert!(
            saw_initial_layout,
            "Expected initial TopologyMessage::DisplayLayout over QUIC stream"
        );
        assert!(
            video_frames >= 3,
            "Expected multiple outbound VideoFrameMessages over QUIC stream"
        );

        // 4. Send inbound QUIC datagrams (InputEvent + FrameAck) and verify routing to HostSessionEngine
        client_conn
            .send_datagram(&WireMessage::Input(InputEvent::MouseButton {
                button: MouseButtonCode::Left,
                state: ElementState::Pressed,
                x: 640.0,
                y: 360.0,
            }))
            .expect("Failed to send InputEvent datagram");
        client_conn
            .send_datagram(&WireMessage::Control(ControlMessage::FrameAck {
                frame_id: 77,
                monitor_id: 1,
                render_delay_us: 250,
            }))
            .expect("Failed to send FrameAck datagram");

        // 5. Send inbound VirtualChannelMessage over QUIC bi stream
        let (mut bi_send, _bi_recv) = client_conn
            .open_bidirectional_stream()
            .await
            .expect("Failed to open bidirectional stream");
        let bi_clipboard = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Files(vec!["/tmp/perigee-test/archive.tar.zst".to_string()]),
        ));
        let framed_bi = encode_length_prefixed(&bi_clipboard).unwrap();
        bi_send.write_all(&framed_bi).await.unwrap();
        bi_send.finish().unwrap();

        // Poll briefly for async inbound datagram, uni-stream, and bi-stream handlers to process messages
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let acked = session.last_acked_frame_id.load(Ordering::SeqCst) == 77;
                let clipboard_matched = session
                    .channel_manager
                    .clipboard_handler
                    .last_content()
                    .await
                    == ClipboardContent::Files(vec![
                        "/tmp/perigee-test/archive.tar.zst".to_string(),
                    ]);
                if acked && clipboard_matched {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for inbound datagrams and virtual channel messages to route");

        // 6. Send Disconnect control message over uni stream and verify session stops
        client_conn
            .send_uni_message(&WireMessage::Control(ControlMessage::Disconnect {
                reason: "Loopback test complete".to_string(),
            }))
            .await
            .expect("Failed to send Disconnect message");

        tokio::time::timeout(Duration::from_secs(5), async {
            while session.is_running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for session to stop after Disconnect");

        assert!(!session.is_running());
        tokio::time::timeout(Duration::from_secs(5), async {
            while daemon.active_session_count().await != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for session to be removed from registry");
        assert_eq!(daemon.active_session_count().await, 0);
    }

    #[tokio::test]
    async fn test_session_removed_when_client_connection_closes() {
        let peers = LoopbackPeers::generate().unwrap();
        let daemon = Arc::new(PerigeeHostDaemon::new(
            "client-close-host-daemon".to_string(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();
        let expected_cert_sha256 = listener.server_cert_sha256;

        let daemon_server = daemon.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = listener
                .accept()
                .await
                .expect("Server failed to accept QUIC connection");
            let session = daemon_server
                .serve_connection(server_conn)
                .await
                .expect("serve_connection should succeed for valid Ed25519 handshake");
            (listener, session)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect to QUIC listener");

        let peer_cert_sha256 = client_conn
            .peer_cert_sha256()
            .expect("Client should capture server TLS 1.3 leaf cert SHA-256");
        assert_eq!(peer_cert_sha256, expected_cert_sha256);

        let hello = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "client-close-quic-client".to_string(),
            client_name: "Loopback Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };

        client_conn
            .send_uni_message(&WireMessage::Handshake(hello))
            .await
            .expect("Client failed to send ClientHello");

        let auth_resp_wire =
            tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for AuthResponse")
                .expect("Failed to receive AuthResponse");
        let WireMessage::Handshake(HandshakeMessage::AuthResponse {
            success: true,
            session_token: Some(session_token),
            ..
        }) = auth_resp_wire
        else {
            panic!("Expected successful AuthResponse, got {auth_resp_wire:?}");
        };
        assert!(!session_token.is_empty());

        let (_listener, session) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("Server task timed out")
            .expect("Server task panicked");
        assert_eq!(session.session_id, session_token);
        assert_eq!(daemon.active_session_count().await, 1);

        client_conn.connection.close(0u32.into(), b"bye");

        tokio::time::timeout(Duration::from_secs(5), async {
            while daemon.active_session_count().await != 0 || session.is_running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for session removal and stop after client close");

        assert_eq!(daemon.active_session_count().await, 0);
        assert!(!session.is_running());
    }

    #[tokio::test]
    async fn test_serve_connection_rejects_non_hello_and_isolates_concurrent_sessions() {
        let peers = LoopbackPeers::generate().unwrap();
        let daemon = Arc::new(PerigeeHostDaemon::new(
            "concurrent-host-daemon".to_string(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let listener = Arc::new(
            QuicServerListener::bind_mtls(
                "127.0.0.1:0".parse().unwrap(),
                QuicTransportConfig::default(),
                peers.server_auth(),
            )
            .expect("Failed to bind QUIC listener"),
        );
        let server_addr = listener.local_addr().unwrap();

        // A first handshake message other than ClientHello gets AuthResponse { success: false }
        let daemon_server = daemon.clone();
        let listener_bad = listener.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = tokio::time::timeout(Duration::from_secs(5), listener_bad.accept())
                .await
                .expect("Timed out waiting to accept non-hello client connection")
                .expect("Failed to accept non-hello client connection");
            daemon_server.serve_connection(server_conn).await
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect");

        client_conn
            .send_uni_message(&WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                session_token: None,
                error_message: None,
            }))
            .await
            .unwrap();

        let resp = tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
            .await
            .expect("Timed out waiting for failure AuthResponse")
            .expect("Failed to read failure AuthResponse");
        assert!(matches!(
            resp,
            WireMessage::Handshake(HandshakeMessage::AuthResponse { success: false, .. })
        ));

        let srv_res = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("Timed out waiting for non-hello server task")
            .expect("Non-hello server task panicked");
        assert!(
            srv_res.is_err(),
            "serve_connection must refuse a first message that is not ClientHello"
        );
        assert_eq!(daemon.active_session_count().await, 0);

        // Verify two concurrent clients can connect and disconnecting one does not disrupt the surviving session
        let daemon_c1 = daemon.clone();
        let listener_c1 = listener.clone();
        let accept_two = tokio::spawn(async move {
            let conn1 = tokio::time::timeout(Duration::from_secs(5), listener_c1.accept())
                .await
                .expect("Timed out waiting to accept concurrent client 1")
                .expect("Failed to accept concurrent client 1");
            let s1 = daemon_c1.serve_connection(conn1).await.unwrap();
            let conn2 = tokio::time::timeout(Duration::from_secs(5), listener_c1.accept())
                .await
                .expect("Timed out waiting to accept concurrent client 2")
                .expect("Failed to accept concurrent client 2");
            let s2 = daemon_c1.serve_connection(conn2).await.unwrap();
            (s1, s2)
        });

        let c1 = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .unwrap();
        let hello1 = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "concurrent-client-1".to_string(),
            client_name: "Viewer 1".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };
        c1.send_uni_message(&WireMessage::Handshake(hello1))
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), c1.recv_uni_message())
            .await
            .expect("Timed out waiting for AuthResponse on concurrent client 1")
            .expect("Failed to receive AuthResponse on concurrent client 1");

        let c2 = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .unwrap();
        let hello2 = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "concurrent-client-2".to_string(),
            client_name: "Viewer 2".to_string(),
            supported_codecs: vec![VideoCodec::H264],
        };
        c2.send_uni_message(&WireMessage::Handshake(hello2))
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), c2.recv_uni_message())
            .await
            .expect("Timed out waiting for AuthResponse on concurrent client 2")
            .expect("Failed to receive AuthResponse on concurrent client 2");

        let (s1, s2) = tokio::time::timeout(Duration::from_secs(5), accept_two)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(daemon.active_session_count().await, 2);

        // Terminate session 1 and verify session 2 remains active and continues streaming
        assert!(daemon.terminate_session(&s1.session_id).await);
        assert!(!s1.is_running());
        assert!(s2.is_running());
        assert_eq!(daemon.active_session_count().await, 1);

        let c2_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_c2_video = false;
        while !saw_c2_video {
            let remaining = c2_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Surviving session 2 should continue streaming video"
            );
            let c2_media = tokio::time::timeout(remaining, c2.recv_uni_message())
                .await
                .expect("Surviving session 2 should continue streaming media")
                .expect("Failed to receive media on surviving session 2");
            match c2_media {
                WireMessage::Video(_) => saw_c2_video = true,
                WireMessage::Topology(TopologyMessage::DisplayLayout { .. }) => {}
                other => panic!("Unexpected wire message on surviving session 2: {other:?}"),
            }
        }

        daemon.shutdown_all_sessions().await;
        assert!(!s2.is_running());
        assert_eq!(daemon.active_session_count().await, 0);
    }

    #[test]
    fn test_bitrate_kbps_saturates() {
        assert_eq!(bitrate_kbps_from_bytes_per_sec(0), 0);
        assert_eq!(bitrate_kbps_from_bytes_per_sec(125_000), 1000);
        assert_eq!(bitrate_kbps_from_bytes_per_sec(u64::MAX), u32::MAX);
    }

    #[tokio::test]
    async fn test_bandwidth_estimate_from_peer_does_not_panic() {
        let session = HostSessionEngine::new(
            "bw-estimate-test".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
        )
        .expect("HostSessionEngine::new should succeed");

        session
            .handle_incoming_wire_message(WireMessage::Control(ControlMessage::BandwidthEstimate {
                bytes_per_sec: u64::MAX,
                rtt_ms: 1.0,
                jitter_ms: 0.0,
            }))
            .await
            .expect("handle_incoming_wire_message should succeed");
    }

    #[tokio::test]
    async fn test_serve_connection_times_out_without_client_hello() {
        let peers = LoopbackPeers::generate().unwrap();
        let mut daemon = PerigeeHostDaemon::new(
            "hello-timeout-host".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        daemon.client_hello_timeout = Duration::from_millis(200);
        let daemon = Arc::new(daemon);
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();
        let daemon_server = daemon.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = listener.accept().await.unwrap();
            let result = daemon_server.serve_connection(server_conn).await;
            (listener, result)
        });
        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect");
        let (_listener, result) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("serve_connection did not time out")
            .unwrap();
        let Err(err) = result else {
            panic!("serve_connection must fail without a ClientHello");
        };
        assert!(
            format!("{err:#}").contains("no ClientHello"),
            "got: {err:#}"
        );
        assert_eq!(daemon.active_session_count().await, 0);
        tokio::time::timeout(Duration::from_secs(5), client_conn.connection.closed())
            .await
            .expect("host did not close the connection");
    }

    struct BlockingCapturer {
        release: Arc<AtomicBool>,
    }

    impl FrameCapturer for BlockingCapturer {
        fn backend_type(&self) -> CaptureBackendType {
            CaptureBackendType::WaylandPipeWire
        }

        fn is_live_display(&self) -> bool {
            true
        }

        fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
            Ok(Vec::new())
        }

        fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            anyhow::bail!("released")
        }
    }

    #[tokio::test]
    async fn test_stop_ends_capture_loop_blocked_in_capture() {
        let session = HostSessionEngine::new(
            "blocked-capture".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
        )
        .unwrap();
        let release = Arc::new(AtomicBool::new(false));
        *session.capturer.lock().await = Box::new(BlockingCapturer {
            release: release.clone(),
        });
        let (tx, mut rx) = mpsc::channel(4);
        session.run_capture_loop(tx).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        session.stop();
        // The loop must not wait for the blocked capture: stop() alone ends the session.
        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            while rx.recv().await.is_some() {}
        })
        .await;
        release.store(true, Ordering::SeqCst);
        closed.expect("capture loop kept its sender after stop");
        assert!(!session.is_running());
    }

    struct BlockingEncoder {
        entered_tx: Option<tokio::sync::oneshot::Sender<()>>,
        release_rx: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl VideoEncoder for BlockingEncoder {
        fn encode(
            &mut self,
            _frame: &CapturedFrame,
            _force_keyframe: bool,
        ) -> Result<perigee_protocol::VideoFrameMessage> {
            if let Some(tx) = self.entered_tx.take() {
                let _ = tx.send(());
            }
            let _ = self.release_rx.lock().unwrap().recv();
            anyhow::bail!("blocking encoder released")
        }

        fn update_bitrate(&mut self, _target_bitrate_kbps: u32) -> Result<()> {
            Ok(())
        }

        fn update_framerate(&mut self, _target_fps: u32) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_capture_loop_stops_while_encoder_blocks() {
        let engine = HostSessionEngine::new(
            "blocked-encode".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                width: 64,
                height: 64,
                target_fps: 200,
                ..EncoderConfig::default()
            },
        )
        .expect("HostSessionEngine::new should succeed");

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *engine.encoder.lock().await = Box::new(BlockingEncoder {
            entered_tx: Some(entered_tx),
            release_rx: std::sync::Mutex::new(release_rx),
        });

        let (outgoing_tx, _outgoing_rx) = mpsc::channel::<WireMessage>(8);
        let (video_tx, mut video_rx) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);
        engine
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .expect("Timed out waiting for encoder.encode() to be entered")
            .expect("entered_tx dropped before signaling");

        engine.stop();

        let exited = tokio::time::timeout(Duration::from_millis(500), async {
            while video_rx.recv().await.is_some() {}
        })
        .await;

        let _ = release_tx.send(());
        exited.expect("capture loop did not exit within 500 ms while encoder was blocked");
        assert!(!engine.is_running());
    }

    #[tokio::test]
    async fn test_video_backlog_is_bounded_and_drops_excess_frames() {
        let session = HostSessionEngine::new(
            "bounded-video-backlog".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                width: 64,
                height: 64,
                target_fps: 200,
                ..EncoderConfig::default()
            },
        )
        .expect("HostSessionEngine::new should succeed");

        let (outgoing_tx, _outgoing_rx) = mpsc::channel::<WireMessage>(256);
        let (video_tx, mut video_rx) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);

        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        // Wait until the bounded video channel fills without draining it.
        tokio::time::timeout(Duration::from_secs(2), async {
            while video_rx.len() < MAX_OUTBOUND_VIDEO_BACKLOG {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("Timed out waiting for video backlog to fill");

        // Allow several more frame intervals to elapse while video_rx stays full.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(video_rx.len() <= MAX_OUTBOUND_VIDEO_BACKLOG);

        // Drain the buffered frames and verify the capture loop kept running and dropped excess frames.
        let mut drained = 0usize;
        while video_rx.try_recv().is_ok() {
            drained += 1;
        }
        assert_eq!(drained, MAX_OUTBOUND_VIDEO_BACKLOG);

        let next = tokio::time::timeout(Duration::from_secs(2), video_rx.recv())
            .await
            .expect("Timed out waiting for video frame after draining backlog")
            .expect("Video channel closed unexpectedly");
        let WireMessage::Video(frame) = next else {
            panic!("Expected WireMessage::Video, got {next:?}");
        };
        assert!(
            frame.frame_id > MAX_OUTBOUND_VIDEO_BACKLOG as u64,
            "Expected dropped frames to advance frame_id beyond {MAX_OUTBOUND_VIDEO_BACKLOG}, got {}",
            frame.frame_id
        );

        // Stopping the session must terminate the capture loop and drop its video_tx cleanly.
        session.stop();
        tokio::time::timeout(Duration::from_secs(2), async {
            while video_rx.recv().await.is_some() {}
        })
        .await
        .expect("Timed out waiting for capture loop to close video channel after stop");
        assert!(!session.is_running());
    }

    struct RecordingEncoder {
        codec: VideoCodec,
        is_keyframe: bool,
        next_frame_id: u64,
        recorded_force_keyframe: Arc<std::sync::Mutex<Vec<bool>>>,
        notify: Arc<tokio::sync::Notify>,
    }

    impl VideoEncoder for RecordingEncoder {
        fn encode(
            &mut self,
            frame: &CapturedFrame,
            force_keyframe: bool,
        ) -> Result<perigee_protocol::VideoFrameMessage> {
            self.next_frame_id += 1;
            {
                let mut recorded = self.recorded_force_keyframe.lock().unwrap();
                recorded.push(force_keyframe);
                if recorded.len() >= 2 {
                    self.notify.notify_waiters();
                }
            }
            Ok(perigee_protocol::VideoFrameMessage {
                frame_id: self.next_frame_id,
                monitor_id: frame.display_id,
                timestamp_us: frame.timestamp_us,
                codec: self.codec,
                is_keyframe: self.is_keyframe,
                width: frame.width,
                height: frame.height,
                stride: frame.stride,
                format: frame.pixel_format,
                payload: vec![0u8; 16],
            })
        }

        fn update_bitrate(&mut self, _target_bitrate_kbps: u32) -> Result<()> {
            Ok(())
        }

        fn update_framerate(&mut self, _target_fps: u32) -> Result<()> {
            Ok(())
        }
    }

    fn dummy_video_message(frame_id: u64) -> WireMessage {
        WireMessage::Video(perigee_protocol::VideoFrameMessage {
            frame_id,
            monitor_id: 1,
            timestamp_us: 0,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: 4,
            height: 4,
            stride: 16,
            format: perigee_protocol::PixelFormat::Bgra8,
            payload: vec![0u8; 16],
        })
    }

    #[tokio::test]
    async fn test_dropped_keyframe_and_interframe_rearm_force_keyframe() {
        async fn assert_drop_rearms(codec: VideoCodec, is_keyframe: bool) {
            let session = HostSessionEngine::new(
                format!("drop-rearm-{codec:?}-{is_keyframe}"),
                CaptureBackendType::WaylandPipeWire,
                EncoderConfig {
                    width: 64,
                    height: 64,
                    target_fps: 200,
                    ..EncoderConfig::default()
                },
            )
            .expect("HostSessionEngine::new should succeed");
            session.force_keyframe_flag.store(false, Ordering::SeqCst);

            let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
            let notify = Arc::new(tokio::sync::Notify::new());
            *session.encoder.lock().await = Box::new(RecordingEncoder {
                codec,
                is_keyframe,
                next_frame_id: 0,
                recorded_force_keyframe: recorded.clone(),
                notify: notify.clone(),
            });

            let (outgoing_tx, _outgoing_rx) = mpsc::channel::<WireMessage>(256);
            let (video_tx, _video_rx) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);
            for i in 0..MAX_OUTBOUND_VIDEO_BACKLOG {
                video_tx
                    .try_send(dummy_video_message(i as u64))
                    .expect("pre-filling bounded video channel should succeed");
            }

            session
                .run_capture_loop_with_video(outgoing_tx, video_tx)
                .await
                .expect("run_capture_loop_with_video should succeed");

            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let notified = notify.notified();
                    if recorded.lock().unwrap().len() >= 2 {
                        break;
                    }
                    notified.await;
                }
            })
            .await
            .expect("Timed out waiting for two encode calls under full video queue");

            session.stop();

            let flags = recorded.lock().unwrap().clone();
            assert!(
                !flags[0],
                "first encode call should observe need_keyframe == false"
            );
            assert!(
                flags[1],
                "subsequent encode call after dropping ({codec:?}, is_keyframe={is_keyframe}) must receive force_keyframe == true"
            );
        }

        // Case 1: encoder-initiated keyframe dropped while need_keyframe is false.
        assert_drop_rearms(VideoCodec::RawBgra, true).await;
        // Case 2: non-raw inter-frame delta dropped while need_keyframe is false.
        assert_drop_rearms(VideoCodec::AV1, false).await;
    }

    #[tokio::test]
    async fn test_outbound_pump_continues_video_after_outgoing_rx_closes() {
        let (outgoing_tx, outgoing_rx) = mpsc::channel::<WireMessage>(8);
        let (video_tx, video_rx) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);
        let (_stop_tx, stop_rx) = watch::channel(false);
        let (sent_tx, mut sent_rx) = mpsc::channel::<WireMessage>(8);

        let pump = tokio::spawn(async move {
            pump_outbound_channels(
                outgoing_rx,
                video_rx,
                stop_rx,
                || true,
                move |msg| {
                    let sent_tx = sent_tx.clone();
                    async move {
                        sent_tx.send(msg).await?;
                        Ok(())
                    }
                },
            )
            .await
        });

        // Close outgoing_tx while video_tx remains open.
        drop(outgoing_tx);
        tokio::time::sleep(Duration::from_millis(10)).await;

        // Video messages must still be pumped after outgoing_rx closes.
        video_tx
            .send(dummy_video_message(42))
            .await
            .expect("video_tx should remain open");
        let received = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
            .await
            .expect("Timed out waiting for video frame after outgoing_rx closed")
            .expect("sent_rx closed unexpectedly");
        match received {
            WireMessage::Video(frame) => assert_eq!(frame.frame_id, 42),
            other => panic!("Expected WireMessage::Video, got {other:?}"),
        }

        // Closing video_tx ends the pump cleanly once both channels are closed.
        drop(video_tx);
        tokio::time::timeout(Duration::from_secs(2), pump)
            .await
            .expect("Timed out waiting for outbound pump to exit after both channels closed")
            .expect("pump task panicked")
            .expect("pump should return Ok(())");

        // Stopping while channels are open and idle must also terminate the pump promptly.
        let (_outgoing_tx2, outgoing_rx2) = mpsc::channel::<WireMessage>(8);
        let (_video_tx2, video_rx2) = mpsc::channel::<WireMessage>(MAX_OUTBOUND_VIDEO_BACKLOG);
        let (stop_tx2, stop_rx2) = watch::channel(false);
        let idle_pump = tokio::spawn(async move {
            pump_outbound_channels(
                outgoing_rx2,
                video_rx2,
                stop_rx2,
                || true,
                |_msg| async { Ok(()) },
            )
            .await
        });
        stop_tx2.send(true).expect("stop_tx2 send should succeed");
        tokio::time::timeout(Duration::from_secs(2), idle_pump)
            .await
            .expect("Timed out waiting for idle outbound pump to exit on stop")
            .expect("idle pump task panicked")
            .expect("idle pump should return Ok(())");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn test_session_with_av1_codec_emits_av1_frames() {
        let session = HostSessionEngine::with_media_and_codec(
            "av1-standin-session".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                width: 128,
                height: 128,
                target_fps: 30,
                target_bitrate_kbps: 1000,
                ..EncoderConfig::default()
            },
            MediaMode::StandIn,
            HostCodec::Av1,
        )
        .expect("HostSessionEngine::with_media_and_codec should succeed with HostCodec::Av1");

        let (outgoing_tx, _outgoing_rx) = mpsc::channel::<WireMessage>(32);
        let (video_tx, mut video_rx) = mpsc::channel::<WireMessage>(8);
        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        let msg = tokio::time::timeout(Duration::from_secs(5), video_rx.recv())
            .await
            .expect("Timed out waiting for AV1 video frame")
            .expect("Video channel closed before emitting a frame");

        session.stop();

        match msg {
            WireMessage::Video(frame) => {
                assert_eq!(frame.codec, VideoCodec::AV1);
                assert!(!frame.payload.is_empty());
                assert_eq!((frame.width, frame.height), (128, 128));
            }
            other => panic!("Expected WireMessage::Video, got {other:?}"),
        }
    }

    #[test]
    fn test_daemon_with_output_index_stores_selected_output() {
        let default_daemon = PerigeeHostDaemon::new(
            "output-default".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        assert_eq!(default_daemon.output_index(), 0);

        let selected_daemon = PerigeeHostDaemon::new(
            "output-selected".to_string(),
            CaptureBackendType::WaylandPipeWire,
        )
        .with_output_index(2);
        assert_eq!(selected_daemon.output_index(), 2);
    }

    #[test]
    fn test_daemon_with_capture_mode_stores_selected_mode() {
        let default_daemon = PerigeeHostDaemon::new(
            "capture-mode-default".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        assert_eq!(default_daemon.capture_mode(), CaptureMode::Auto);

        let selected_daemon = PerigeeHostDaemon::new(
            "capture-mode-selected".to_string(),
            CaptureBackendType::WaylandPipeWire,
        )
        .with_capture_mode(CaptureMode::Dmabuf);
        assert_eq!(selected_daemon.capture_mode(), CaptureMode::Dmabuf);
    }

    #[test]
    fn test_daemon_with_broker_socket_stores_path() {
        let default_daemon = PerigeeHostDaemon::new(
            "broker-default".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        assert!(default_daemon.broker_socket().is_none());

        let selected_daemon = PerigeeHostDaemon::new(
            "broker-selected".to_string(),
            CaptureBackendType::WaylandPipeWire,
        )
        .with_broker_socket(Some(PathBuf::from("/run/perigee/capture-broker.sock")));
        assert_eq!(
            selected_daemon.broker_socket(),
            Some(Path::new("/run/perigee/capture-broker.sock"))
        );
    }

    #[tokio::test]
    async fn test_standin_raw_and_av1_emit_valid_full_frames_across_all_backends() {
        let backends = [
            CaptureBackendType::WaylandPipeWire,
            CaptureBackendType::X11Fallback,
            CaptureBackendType::MacOsScreenCaptureKit,
            CaptureBackendType::WindowsDxgi,
        ];
        let expected_raw_len = (STANDIN_FRAME_WIDTH * STANDIN_FRAME_HEIGHT * 4) as usize;

        for backend in backends {
            // Raw codec path
            let raw_engine = HostSessionEngine::with_media_and_codec(
                format!("standin-raw-{backend:?}"),
                backend,
                EncoderConfig::default(),
                MediaMode::StandIn,
                HostCodec::Raw,
            )
            .expect("StandIn Raw session should initialize");

            let raw_frame = {
                let mut cap = raw_engine.capturer.lock().await;
                assert!(
                    !cap.is_live_display(),
                    "StandIn capturer must not probe live displays for {backend:?}"
                );
                assert_eq!(cap.backend_type(), backend);
                cap.capture_next_frame()
                    .expect("StandIn Raw capture_next_frame should succeed")
            };
            assert_eq!(raw_frame.width, STANDIN_FRAME_WIDTH);
            assert_eq!(raw_frame.height, STANDIN_FRAME_HEIGHT);
            assert_eq!(raw_frame.stride, STANDIN_FRAME_WIDTH * 4);
            assert_eq!(raw_frame.pixel_format, PixelFormat::Bgra8);
            assert_eq!(raw_frame.data.len(), expected_raw_len);
            assert!(!raw_frame.is_dmabuf_or_metal_handle);

            let raw_msg = {
                let mut enc = raw_engine.encoder.lock().await;
                enc.encode(&raw_frame, true)
                    .expect("RawVideoEncoder should encode StandIn frame")
            };
            assert_eq!(raw_msg.codec, VideoCodec::RawBgra);
            assert_eq!(raw_msg.width, STANDIN_FRAME_WIDTH);
            assert_eq!(raw_msg.height, STANDIN_FRAME_HEIGHT);
            assert_eq!(raw_msg.stride, STANDIN_FRAME_WIDTH * 4);
            assert_eq!(raw_msg.payload.len(), expected_raw_len);

            // AV1 codec path
            #[cfg(target_os = "linux")]
            {
                let av1_engine = HostSessionEngine::with_media_and_codec(
                    format!("standin-av1-{backend:?}"),
                    backend,
                    EncoderConfig::default(),
                    MediaMode::StandIn,
                    HostCodec::Av1,
                )
                .expect("StandIn AV1 session should initialize");

                let av1_frame = {
                    let mut cap = av1_engine.capturer.lock().await;
                    assert!(
                        !cap.is_live_display(),
                        "StandIn capturer must not probe live displays for {backend:?}"
                    );
                    assert_eq!(cap.backend_type(), backend);
                    cap.capture_next_frame()
                        .expect("StandIn AV1 capture_next_frame should succeed")
                };
                assert_eq!(av1_frame.width, STANDIN_FRAME_WIDTH);
                assert_eq!(av1_frame.height, STANDIN_FRAME_HEIGHT);
                assert_eq!(av1_frame.stride, STANDIN_FRAME_WIDTH * 4);
                assert_eq!(av1_frame.pixel_format, PixelFormat::Bgra8);
                assert_eq!(av1_frame.data.len(), expected_raw_len);

                let av1_msg = {
                    let mut enc = av1_engine.encoder.lock().await;
                    enc.encode(&av1_frame, true)
                        .expect("GstreamerAv1Encoder should encode StandIn frame")
                };
                assert_eq!(av1_msg.codec, VideoCodec::AV1);
                assert!(av1_msg.is_keyframe);
                assert!(!av1_msg.payload.is_empty());
                assert_eq!(av1_msg.width, STANDIN_FRAME_WIDTH);
                assert_eq!(av1_msg.height, STANDIN_FRAME_HEIGHT);
            }

            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                for codec in [HostCodec::Av1, HostCodec::H264] {
                    let err = match HostSessionEngine::with_media_and_codec(
                        format!("standin-{codec:?}-{backend:?}"),
                        backend,
                        EncoderConfig::default(),
                        MediaMode::StandIn,
                        codec,
                    ) {
                        Ok(_) => panic!(
                            "StandIn {codec:?} should return Err on unsupported OS for {backend:?}"
                        ),
                        Err(err) => err,
                    };
                    let msg = err.to_string();
                    assert!(
                        msg.contains("Linux (GStreamer)")
                            && msg.contains("Windows (Media Foundation)"),
                        "unexpected unsupported-OS {codec:?} error message: {msg}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_build_standin_compressed_encoder_rejects_raw_codec() {
        let result = HostSessionEngine::build_standin_compressed_encoder(
            EncoderConfig::default(),
            HostCodec::Raw,
        );
        assert!(
            result.is_err(),
            "build_standin_compressed_encoder must return Err for HostCodec::Raw"
        );
    }

    #[tokio::test]
    async fn test_standin_raw_codec_does_not_require_gstreamer() {
        let engine = HostSessionEngine::with_media_and_codec(
            "standin-raw-cross-platform".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
            MediaMode::StandIn,
            HostCodec::Raw,
        )
        .expect("StandIn Raw session should initialize without GStreamer");

        let frame = {
            let mut cap = engine.capturer.lock().await;
            cap.capture_next_frame()
                .expect("StandIn capture_next_frame should succeed")
        };

        let msg = {
            let mut enc = engine.encoder.lock().await;
            enc.encode(&frame, true)
                .expect("RawVideoEncoder should encode frame without GStreamer")
        };

        let expected_len = (STANDIN_FRAME_WIDTH * STANDIN_FRAME_HEIGHT * 4) as usize;
        assert_eq!(msg.codec, VideoCodec::RawBgra);
        assert!(msg.is_keyframe);
        assert_eq!(msg.width, STANDIN_FRAME_WIDTH);
        assert_eq!(msg.height, STANDIN_FRAME_HEIGHT);
        assert_eq!(msg.stride, STANDIN_FRAME_WIDTH * 4);
        assert_eq!(msg.format, PixelFormat::Bgra8);
        assert_eq!(msg.payload.len(), expected_len);
    }

    #[tokio::test]
    async fn test_capture_loop_emits_no_standin_audio() {
        let session = HostSessionEngine::new(
            "no-standin-audio-test".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
        )
        .expect("HostSessionEngine::new should succeed");

        let (outgoing_tx, mut outgoing_rx) = mpsc::channel(32);
        let (video_tx, mut video_rx) = mpsc::channel(32);
        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        assert!(
            !session.audio_capturer.is_capturing(),
            "HostSessionEngine must not start stand-in audio capture automatically"
        );

        tokio::time::sleep(Duration::from_millis(80)).await;

        let mut video_count = 0usize;
        while let Ok(msg) = video_rx.try_recv() {
            match msg {
                WireMessage::Video(v) => {
                    assert_eq!(v.width, STANDIN_FRAME_WIDTH);
                    assert_eq!(v.height, STANDIN_FRAME_HEIGHT);
                    assert_eq!(v.codec, VideoCodec::RawBgra);
                    assert_eq!(v.payload.len(), (v.stride as usize) * (v.height as usize));
                    video_count += 1;
                }
                other => panic!("Expected only WireMessage::Video on video_rx, got {other:?}"),
            }
        }
        if video_count == 0 {
            let msg = tokio::time::timeout(Duration::from_secs(2), video_rx.recv())
                .await
                .expect("Timed out waiting for VideoFrameMessage")
                .expect("video_rx closed before yielding a frame");
            match msg {
                WireMessage::Video(v) => {
                    assert_eq!(v.width, STANDIN_FRAME_WIDTH);
                    assert_eq!(v.height, STANDIN_FRAME_HEIGHT);
                    assert_eq!(v.codec, VideoCodec::RawBgra);
                    assert_eq!(v.payload.len(), (v.stride as usize) * (v.height as usize));
                    video_count += 1;
                }
                other => panic!("Expected WireMessage::Video on video_rx, got {other:?}"),
            }
        }
        assert!(video_count >= 1, "Expected at least one valid video frame");

        let mut audio_count = 0usize;
        while let Ok(msg) = outgoing_rx.try_recv() {
            if matches!(msg, WireMessage::Audio(_)) {
                audio_count += 1;
            }
        }
        assert_eq!(
            audio_count, 0,
            "Expected zero WireMessage::Audio messages on outgoing_rx"
        );
        assert!(!session.audio_capturer.is_capturing());

        session.stop();
    }

    #[tokio::test]
    async fn test_host_serve_connection_bidirectional_clipboard_over_bi_stream() {
        let peers = LoopbackPeers::generate().unwrap();
        let daemon = Arc::new(PerigeeHostDaemon::new(
            "clipboard-loopback-host".to_string(),
            CaptureBackendType::WaylandPipeWire,
        ));
        let host_clip = MemoryClipboardHandle::new();
        let host_clip_factory = host_clip.clone();
        daemon.set_channel_manager_factory(move || {
            let handler =
                ClipboardChannelHandler::with_backend(Box::new(host_clip_factory.backend()))
                    .with_poll_interval(Duration::from_millis(20));
            Arc::new(VirtualChannelManager::with_clipboard_handler(handler))
        });

        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let daemon_server = daemon.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = listener
                .accept()
                .await
                .expect("Server failed to accept QUIC connection");
            let session = daemon_server
                .serve_connection(server_conn)
                .await
                .expect("serve_connection should succeed for a valid ClientHello");
            (listener, session)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect to QUIC listener");

        let hello = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "clipboard-loopback-client".to_string(),
            client_name: "Clipboard Loopback Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };
        client_conn
            .send_uni_message(&WireMessage::Handshake(hello))
            .await
            .expect("Client failed to send ClientHello");

        let auth_resp =
            tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for AuthResponse")
                .expect("Failed to receive AuthResponse");
        assert!(
            matches!(
                auth_resp,
                WireMessage::Handshake(HandshakeMessage::AuthResponse { success: true, .. })
            ),
            "Expected successful AuthResponse, got {auth_resp:?}"
        );

        let (_listener, session) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("Server task timed out")
            .expect("Server task panicked");
        assert_eq!(daemon.active_session_count().await, 1);

        // (a) Host local clipboard update flows to client over QUIC bi-stream within 2 s.
        host_clip.set_text("host-clipboard-1");
        let (_bi_send, mut bi_recv) =
            tokio::time::timeout(Duration::from_secs(2), client_conn.connection.accept_bi())
                .await
                .expect("Timed out waiting for host outbound clipboard bi-stream")
                .expect("Failed to accept host outbound clipboard bi-stream");
        let raw_bi = tokio::time::timeout(
            Duration::from_secs(2),
            bi_recv.read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4),
        )
        .await
        .expect("Timed out reading host outbound clipboard bi-stream")
        .expect("Failed to read host outbound clipboard bi-stream");
        let decoded = decode_length_prefixed(&raw_bi)
            .expect("Failed to decode host outbound clipboard bi-stream");
        match decoded {
            WireMessage::Channel(VirtualChannelMessage::Clipboard(ClipboardPayload::Text(
                text,
            ))) => {
                assert_eq!(text, "host-clipboard-1");
            }
            other => panic!("Expected ClipboardPayload::Text(\"host-clipboard-1\"), got {other:?}"),
        }

        // (b) Client sends clipboard text over QUIC bi-stream -> host updates without echo-back.
        let (mut client_bi_send, _client_bi_recv) = client_conn
            .open_bidirectional_stream()
            .await
            .expect("Failed to open client outbound clipboard bi-stream");
        let client_clip_msg = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text("client-clipboard-1".to_string()),
        ));
        let framed_client_clip = encode_length_prefixed(&client_clip_msg)
            .expect("Failed to encode client clipboard message");
        client_bi_send.write_all(&framed_client_clip).await.unwrap();
        client_bi_send.finish().unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            while host_clip.get_text().as_deref() != Some("client-clipboard-1") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for host clipboard backend to receive client text");
        assert_eq!(host_clip.get_text().as_deref(), Some("client-clipboard-1"));
        assert_eq!(host_clip.write_count(), 1);

        let echo_back = tokio::time::timeout(
            Duration::from_millis(100),
            client_conn.connection.accept_bi(),
        )
        .await;
        assert!(
            echo_back.is_err(),
            "Host must not echo client clipboard update back over a bi-stream"
        );

        // (c) Clean disconnect tears down the session and clears active_session_count.
        client_conn
            .send_uni_message(&WireMessage::Control(ControlMessage::Disconnect {
                reason: "Clipboard loopback test complete".to_string(),
            }))
            .await
            .expect("Failed to send Disconnect message");

        tokio::time::timeout(Duration::from_secs(5), async {
            while session.is_running() || daemon.active_session_count().await != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for session teardown after Disconnect");
        assert_eq!(daemon.active_session_count().await, 0);
    }

    #[tokio::test]
    async fn test_host_outbound_oversized_channel_message_is_non_fatal() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let accept_task = tokio::spawn(async move {
            let server_conn = listener
                .accept()
                .await
                .expect("Server failed to accept QUIC connection");
            (listener, server_conn)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect to QUIC listener");

        let (_listener, server_conn) = tokio::time::timeout(Duration::from_secs(5), accept_task)
            .await
            .expect("Server accept timed out")
            .expect("Server accept panicked");
        let server_conn = Arc::new(server_conn);

        let oversized_msg = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text("x".repeat(perigee_protocol::MAX_WIRE_FRAME_BYTES + 1)),
        ));
        let valid_msg = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text("after-oversized-host".to_string()),
        ));

        let (outgoing_tx, outgoing_rx) = mpsc::channel::<WireMessage>(8);
        let (_video_tx, video_rx) = mpsc::channel::<WireMessage>(8);
        let (stop_tx, stop_rx) = watch::channel(false);

        outgoing_tx.send(oversized_msg).await.unwrap();
        outgoing_tx.send(valid_msg.clone()).await.unwrap();
        drop(outgoing_tx);
        drop(_video_tx);

        let bytes_before = server_conn.metrics.bytes_sent.load(Ordering::Relaxed);
        let conn_for_pump = server_conn.clone();
        let pump_task = tokio::spawn(async move {
            pump_outbound_channels(
                outgoing_rx,
                video_rx,
                stop_rx,
                || true,
                move |msg| {
                    let conn = conn_for_pump.clone();
                    async move { send_outbound_channel_message(&conn, "oversized-test", &msg).await }
                },
            )
            .await
        });

        let (_bi_send, mut bi_recv) =
            tokio::time::timeout(Duration::from_secs(2), client_conn.connection.accept_bi())
                .await
                .expect("Timed out waiting for subsequent valid host bi-stream")
                .expect("Failed to accept subsequent valid host bi-stream");
        let raw_bi = tokio::time::timeout(
            Duration::from_secs(2),
            bi_recv.read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4),
        )
        .await
        .expect("Timed out reading host outbound bi-stream")
        .expect("Failed to read host outbound bi-stream");
        let decoded = decode_length_prefixed(&raw_bi)
            .expect("Failed to decode subsequent valid host channel message");
        assert_eq!(decoded, valid_msg);

        let pump_res = tokio::time::timeout(Duration::from_secs(2), pump_task)
            .await
            .expect("Outbound pump timed out")
            .expect("Outbound pump panicked");
        assert!(
            pump_res.is_ok(),
            "Oversized outbound channel message must not fail the host pump: {pump_res:?}"
        );
        let bytes_after = server_conn.metrics.bytes_sent.load(Ordering::Relaxed);
        assert!(
            bytes_after > bytes_before,
            "Expected bytes_sent to reflect the subsequent valid message"
        );
        let _ = stop_tx.send(true);
    }

    #[tokio::test]
    async fn test_host_capture_loop_seeds_preexisting_clipboard_without_emitting() {
        let host_clip = MemoryClipboardHandle::new();
        host_clip.set_text("pre-existing-host");

        let handler = ClipboardChannelHandler::with_backend(Box::new(host_clip.backend()))
            .with_poll_interval(Duration::from_millis(20));
        let channel_manager = Arc::new(VirtualChannelManager::with_clipboard_handler(handler));

        let session = HostSessionEngine::with_session_options(
            "seed-clipboard-test".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
            SessionBuildOptions {
                media: MediaMode::StandIn,
                codec: HostCodec::Raw,
                output_index: 0,
                capture_mode: CaptureMode::Auto,
                broker_socket: None,
                channel_manager: Some(channel_manager),
            },
        )
        .expect("HostSessionEngine::with_session_options should succeed");

        let (outgoing_tx, mut outgoing_rx) = mpsc::channel(32);
        let (video_tx, _video_rx) = mpsc::channel(32);
        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        let quiet_deadline = tokio::time::Instant::now() + Duration::from_millis(80);
        loop {
            match tokio::time::timeout_at(quiet_deadline, outgoing_rx.recv()).await {
                Err(_) => break,
                Ok(Some(WireMessage::Channel(other))) => {
                    panic!(
                        "Pre-existing host clipboard must not be emitted at session start, got {other:?}"
                    );
                }
                Ok(Some(_)) => {}
                Ok(None) => panic!("outgoing_rx closed unexpectedly"),
            }
        }

        host_clip.set_text("fresh-host");

        let emitted = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match outgoing_rx.recv().await {
                    Some(WireMessage::Channel(msg)) => return msg,
                    Some(_) => continue,
                    None => panic!("outgoing_rx closed before emitting fresh-host clipboard"),
                }
            }
        })
        .await
        .expect("Timed out waiting for fresh-host clipboard emission");

        assert_eq!(
            emitted,
            VirtualChannelMessage::Clipboard(ClipboardPayload::Text("fresh-host".to_string()))
        );

        session.stop();
    }

    #[test]
    fn test_live_and_follow_seat_engine_reject_raw_codec() {
        for media in [MediaMode::Live, MediaMode::FollowSeat] {
            let err = match HostSessionEngine::with_media_and_codec(
                format!("reject-raw-{media:?}"),
                CaptureBackendType::WaylandPipeWire,
                EncoderConfig::default(),
                media,
                HostCodec::Raw,
            ) {
                Ok(_) => panic!("expected {media:?} + HostCodec::Raw to return Err"),
                Err(err) => err,
            };
            let msg = format!("{err:#}");
            assert!(
                msg.contains("HostCodec::Av1"),
                "expected error mentioning HostCodec::Av1 for {media:?}, got: {msg}"
            );
        }
    }

    #[tokio::test]
    async fn test_host_offered_video_codecs_and_negotiation_fallback() {
        assert_eq!(
            host_offered_video_codecs(MediaMode::StandIn, HostCodec::Raw),
            vec![VideoCodec::RawBgra]
        );
        assert!(host_offered_video_codecs(MediaMode::Live, HostCodec::Raw).is_empty());
        assert!(host_offered_video_codecs(MediaMode::FollowSeat, HostCodec::Raw).is_empty());

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            assert!(host_offered_video_codecs(MediaMode::StandIn, HostCodec::Av1).is_empty());
            assert!(host_offered_video_codecs(MediaMode::StandIn, HostCodec::H264).is_empty());
            assert!(host_offered_video_codecs(MediaMode::Live, HostCodec::Av1).is_empty());
            assert!(host_offered_video_codecs(MediaMode::Live, HostCodec::H264).is_empty());
        }

        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                host_offered_video_codecs(MediaMode::StandIn, HostCodec::Av1),
                vec![VideoCodec::AV1, VideoCodec::H264]
            );
            assert_eq!(
                host_offered_video_codecs(MediaMode::StandIn, HostCodec::H264),
                vec![VideoCodec::H264]
            );
        }

        // Cross-platform: disjoint client codec ([VideoCodec::RawBgra]) on compressed host receives
        // AuthResponse { success: false }.
        {
            let peers = LoopbackPeers::generate().unwrap();
            let daemon = Arc::new(
                PerigeeHostDaemon::new(
                    "codec-mismatch-host".to_string(),
                    CaptureBackendType::WaylandPipeWire,
                )
                .with_codec(HostCodec::Av1),
            );
            let listener = QuicServerListener::bind_mtls(
                "127.0.0.1:0".parse().unwrap(),
                QuicTransportConfig::default(),
                peers.server_auth(),
            )
            .expect("Failed to bind QUIC listener");
            let server_addr = listener.local_addr().unwrap();

            let daemon_server = daemon.clone();
            let server_task = tokio::spawn(async move {
                let server_conn = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                    .await
                    .expect("timed out waiting to accept disjoint-codec client")
                    .expect("accept failed");
                let res = daemon_server.serve_connection(server_conn).await;
                (listener, res)
            });

            let client = QuicClientTransport::new(QuicTransportConfig::default());
            let client_conn = client
                .connect_mtls(server_addr, peers.client_auth())
                .await
                .expect("client connect failed");

            client_conn
                .send_uni_message(&WireMessage::Handshake(HandshakeMessage::ClientHello {
                    protocol_version: 1,
                    client_id: "raw-only-client".to_string(),
                    client_name: "RawBgra Client".to_string(),
                    supported_codecs: vec![VideoCodec::RawBgra],
                }))
                .await
                .expect("failed to send ClientHello");

            let resp = tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("timed out waiting for AuthResponse")
                .expect("failed to recv AuthResponse");
            match resp {
                WireMessage::Handshake(HandshakeMessage::AuthResponse {
                    success: false,
                    session_token: None,
                    error_message: Some(msg),
                }) => {
                    assert!(
                        msg.contains("No compatible video codec"),
                        "unexpected mismatch message: {msg}"
                    );
                }
                other => panic!("expected failed AuthResponse for disjoint codecs, got {other:?}"),
            }

            let (_listener, server_res) = tokio::time::timeout(Duration::from_secs(5), server_task)
                .await
                .expect("server task timed out")
                .expect("server task panicked");
            assert!(
                server_res.is_err(),
                "serve_connection must return Err on codec mismatch"
            );
        }

        // Linux: Av1-configured host negotiates down to H264 when client only supports H264.
        #[cfg(target_os = "linux")]
        {
            let peers = LoopbackPeers::generate().unwrap();
            let daemon = Arc::new(
                PerigeeHostDaemon::new(
                    "codec-fallback-host".to_string(),
                    CaptureBackendType::WaylandPipeWire,
                )
                .with_codec(HostCodec::Av1),
            );
            let listener = QuicServerListener::bind_mtls(
                "127.0.0.1:0".parse().unwrap(),
                QuicTransportConfig::default(),
                peers.server_auth(),
            )
            .expect("Failed to bind QUIC listener");
            let server_addr = listener.local_addr().unwrap();

            let daemon_server = daemon.clone();
            let server_task = tokio::spawn(async move {
                let server_conn = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                    .await
                    .expect("timed out waiting to accept H264 fallback client")
                    .expect("accept failed");
                let session = daemon_server
                    .serve_connection(server_conn)
                    .await
                    .expect("serve_connection should negotiate H264 fallback");
                (listener, session)
            });

            let client = QuicClientTransport::new(QuicTransportConfig::default());
            let client_conn = client
                .connect_mtls(server_addr, peers.client_auth())
                .await
                .expect("client connect failed");

            client_conn
                .send_uni_message(&WireMessage::Handshake(HandshakeMessage::ClientHello {
                    protocol_version: 1,
                    client_id: "h264-only-client".to_string(),
                    client_name: "H264 Client".to_string(),
                    supported_codecs: vec![VideoCodec::H264],
                }))
                .await
                .expect("failed to send ClientHello");

            let resp = tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("timed out waiting for AuthResponse")
                .expect("failed to recv AuthResponse");
            assert!(
                matches!(
                    resp,
                    WireMessage::Handshake(HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(_),
                        error_message: None,
                    })
                ),
                "expected successful AuthResponse for H264 fallback, got {resp:?}"
            );

            // Receive the first video frame and confirm it is encoded as H264.
            let negotiated_video = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match client_conn.recv_uni_message().await {
                        Ok(WireMessage::Video(vf)) => return vf,
                        Ok(_) => continue,
                        Err(err) => panic!("error receiving video frame: {err:#}"),
                    }
                }
            })
            .await
            .expect("timed out waiting for H264 video frame");
            assert_eq!(negotiated_video.codec, VideoCodec::H264);
            assert!(!negotiated_video.payload.is_empty());

            let (_listener, session) = tokio::time::timeout(Duration::from_secs(5), server_task)
                .await
                .expect("server task timed out")
                .expect("server task panicked");
            session.stop();
        }
    }

    #[tokio::test]
    async fn test_capture_loop_handles_buffering_encoder_none_without_error() {
        struct BufferingEncoder {
            calls: u64,
        }

        impl VideoEncoder for BufferingEncoder {
            fn encode(
                &mut self,
                _frame: &CapturedFrame,
                _force_keyframe: bool,
            ) -> Result<perigee_protocol::VideoFrameMessage> {
                Err(anyhow!("encode should not be called directly"))
            }

            fn encode_optional(
                &mut self,
                frame: &CapturedFrame,
                _force_keyframe: bool,
            ) -> Result<Option<perigee_protocol::VideoFrameMessage>> {
                self.calls += 1;
                if self.calls == 1 {
                    Ok(None)
                } else {
                    Ok(Some(perigee_protocol::VideoFrameMessage {
                        frame_id: self.calls - 1,
                        monitor_id: frame.display_id,
                        timestamp_us: frame.timestamp_us,
                        codec: VideoCodec::H264,
                        is_keyframe: self.calls == 2,
                        width: frame.width,
                        height: frame.height,
                        stride: frame.width,
                        format: perigee_protocol::PixelFormat::NV12,
                        payload: vec![0x00, 0x00, 0x00, 0x01, 0x67],
                    }))
                }
            }

            fn update_bitrate(&mut self, _target_bitrate_kbps: u32) -> Result<()> {
                Ok(())
            }

            fn update_framerate(&mut self, _target_fps: u32) -> Result<()> {
                Ok(())
            }
        }

        let session = HostSessionEngine::new(
            "buffering-encoder-test".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                target_fps: 60,
                ..EncoderConfig::default()
            },
        )
        .expect("HostSessionEngine::new should succeed");
        *session.encoder.lock().await = Box::new(BufferingEncoder { calls: 0 });

        let (ctrl_tx, _ctrl_rx) = mpsc::channel(16);
        let (video_tx, mut video_rx) = mpsc::channel(16);
        session
            .run_capture_loop_with_video(ctrl_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        let received = tokio::time::timeout(Duration::from_secs(3), video_rx.recv())
            .await
            .expect("timed out waiting for frame 1 after initial Ok(None) buffering")
            .expect("video_rx closed unexpectedly");
        match received {
            WireMessage::Video(vf) => {
                assert_eq!(vf.frame_id, 1);
                assert_eq!(vf.codec, VideoCodec::H264);
                assert!(vf.is_keyframe);
            }
            other => panic!("expected WireMessage::Video, got {other:?}"),
        }

        assert!(
            session.is_running(),
            "session must remain active after initial Ok(None) buffering"
        );
        assert!(
            !*session.subscribe_stop().borrow(),
            "stop signal must not fire on Ok(None) buffering"
        );
        session.stop();
    }

    #[tokio::test]
    async fn test_standin_session_streams_initial_layout_and_applies_resize_request() {
        let peers = LoopbackPeers::generate().unwrap();
        let daemon = Arc::new(PerigeeHostDaemon::new(
            "standin-resize-host".to_string(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let daemon_server = daemon.clone();
        let server_task = tokio::spawn(async move {
            let server_conn = listener
                .accept()
                .await
                .expect("Server failed to accept QUIC connection");
            let session = daemon_server
                .serve_connection(server_conn)
                .await
                .expect("serve_connection should succeed");
            (listener, session)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(server_addr, peers.client_auth())
            .await
            .expect("Client failed to connect");

        client_conn
            .send_uni_message(&WireMessage::Handshake(HandshakeMessage::ClientHello {
                protocol_version: 1,
                client_id: "standin-resize-client".to_string(),
                client_name: "Resize Test Viewer".to_string(),
                supported_codecs: vec![VideoCodec::RawBgra],
            }))
            .await
            .expect("Client failed to send ClientHello");

        let auth_resp =
            tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for AuthResponse")
                .expect("Failed to receive AuthResponse");
        assert!(matches!(
            auth_resp,
            WireMessage::Handshake(HandshakeMessage::AuthResponse { success: true, .. })
        ));

        let (_listener, _session) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("Server task timed out")
            .expect("Server task panicked");

        // 1. Assert initial DisplayLayout reports 320x180.
        let init_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_initial_layout = false;
        while !saw_initial_layout {
            let remaining = init_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for initial 320x180 DisplayLayout"
            );
            let msg = tokio::time::timeout(remaining, client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for initial layout")
                .expect("Failed to read stream");
            if let WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) = msg {
                assert_eq!(monitors.len(), 1);
                assert_eq!(monitors[0].monitor_id, 1);
                assert_eq!(monitors[0].width, STANDIN_FRAME_WIDTH);
                assert_eq!(monitors[0].height, STANDIN_FRAME_HEIGHT);
                assert_eq!(monitors[0].scale_factor, 1.0);
                saw_initial_layout = true;
            }
        }

        // 2. Send ResizeRequest 800x600 @ 1.5x over a unidirectional stream.
        client_conn
            .send_uni_message(&WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 800,
                height: 600,
                scale_factor: 1.5,
            }))
            .await
            .expect("Client failed to send ResizeRequest");

        // 3. Verify updated DisplayLayout (800x600, scale_factor == 1.5) and subsequent 800x600 keyframe.
        let resize_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_resized_layout = false;
        let mut saw_resized_keyframe = false;
        while !saw_resized_layout || !saw_resized_keyframe {
            let remaining = resize_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for resized layout ({saw_resized_layout}) and 800x600 keyframe ({saw_resized_keyframe})"
            );
            let msg = tokio::time::timeout(remaining, client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for resized media")
                .expect("Failed to read stream after resize");
            match msg {
                WireMessage::Topology(TopologyMessage::DisplayLayout { monitors })
                    if monitors.len() == 1
                        && monitors[0].width == 800
                        && monitors[0].height == 600 =>
                {
                    assert_eq!(monitors[0].monitor_id, 1);
                    assert_eq!(monitors[0].scale_factor, 1.5);
                    saw_resized_layout = true;
                }
                WireMessage::Video(v)
                    if v.width == 800 && v.height == 600 && !saw_resized_keyframe =>
                {
                    assert!(
                        v.is_keyframe,
                        "First resized 800x600 VideoFrameMessage must be a keyframe"
                    );
                    saw_resized_keyframe = true;
                }
                _ => {}
            }
        }

        daemon.shutdown_all_sessions().await;
    }

    #[tokio::test]
    async fn test_resize_request_rejects_invalid_and_clamps_standin_bounds() {
        let session = HostSessionEngine::new(
            "standin-resize-bounds".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                target_fps: 60,
                ..EncoderConfig::default()
            },
        )
        .expect("HostSessionEngine::new should succeed");

        let (outgoing_tx, mut outgoing_rx) = mpsc::channel(64);
        let (video_tx, mut video_rx) = mpsc::channel(64);
        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        // Drain initial 320x180 DisplayLayout.
        let initial = tokio::time::timeout(Duration::from_secs(2), outgoing_rx.recv())
            .await
            .expect("Timed out waiting for initial DisplayLayout")
            .expect("outgoing_rx closed");
        match initial {
            WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) => {
                assert_eq!(monitors.len(), 1);
                assert_eq!(monitors[0].width, STANDIN_FRAME_WIDTH);
                assert_eq!(monitors[0].height, STANDIN_FRAME_HEIGHT);
            }
            other => panic!("Expected initial DisplayLayout, got {other:?}"),
        }

        // Invalid ResizeRequests (0x0 and 99999x99999) must be ignored without stopping the session.
        session
            .handle_incoming_wire_message(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 0,
                height: 0,
                scale_factor: 1.0,
            }))
            .await
            .expect("Invalid 0x0 ResizeRequest must not fail handle_incoming_wire_message");
        session
            .handle_incoming_wire_message(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 99_999,
                height: 99_999,
                scale_factor: 2.0,
            }))
            .await
            .expect("Invalid 99999x99999 ResizeRequest must not fail handle_incoming_wire_message");
        assert!(
            session.is_running(),
            "Session must stay active after invalid ResizeRequests"
        );
        {
            let cap = session.capturer.lock().await;
            let monitors = cap.enumerate_monitors().unwrap();
            assert_eq!(monitors[0].width, STANDIN_FRAME_WIDTH);
            assert_eq!(monitors[0].height, STANDIN_FRAME_HEIGHT);
        }

        // 3840x2160 on StandInCapturer must clamp to 1920x1080 and keep wire frames < MAX_WIRE_FRAME_BYTES.
        session
            .handle_incoming_wire_message(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 3840,
                height: 2160,
                scale_factor: 2.0,
            }))
            .await
            .expect("3840x2160 ResizeRequest should queue cleanly");

        let clamp_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_clamped_layout = false;
        while !saw_clamped_layout {
            let remaining = clamp_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for clamped 1920x1080 DisplayLayout"
            );
            let msg = tokio::time::timeout(remaining, outgoing_rx.recv())
                .await
                .expect("Timed out waiting for clamped DisplayLayout")
                .expect("outgoing_rx closed");
            if let WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) = msg {
                assert_eq!(monitors.len(), 1);
                assert_eq!(monitors[0].width, STANDIN_MAX_RESIZE_WIDTH);
                assert_eq!(monitors[0].height, STANDIN_MAX_RESIZE_HEIGHT);
                assert_eq!(monitors[0].scale_factor, 2.0);
                saw_clamped_layout = true;
            }
        }

        // Verify a post-resize clamped video frame is decimated to 960x540 and stays strictly below MAX_WIRE_FRAME_BYTES.
        let clamped_frame_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_clamped_frame = false;
        while !saw_clamped_frame {
            let remaining = clamped_frame_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for post-resize clamped 960x540 VideoFrameMessage"
            );
            let frame_msg = tokio::time::timeout(remaining, video_rx.recv())
                .await
                .expect("Timed out waiting for clamped video frame")
                .expect("video_rx closed");
            if let WireMessage::Video(ref v) = frame_msg
                && (v.width, v.height) != (STANDIN_FRAME_WIDTH, STANDIN_FRAME_HEIGHT)
            {
                assert_eq!((v.width, v.height), (960, 540));
                assert_eq!(v.payload.len(), 960 * 540 * 4);
                let encoded_bytes = perigee_protocol::encode_length_prefixed(&frame_msg)
                    .expect("Clamped frame must encode cleanly");
                assert!(
                    encoded_bytes.len() < perigee_protocol::MAX_WIRE_FRAME_BYTES,
                    "Encoded frame {} bytes must remain below MAX_WIRE_FRAME_BYTES ({})",
                    encoded_bytes.len(),
                    perigee_protocol::MAX_WIRE_FRAME_BYTES
                );
                saw_clamped_frame = true;
            }
        }

        // Verify 800x600 passes un-decimated through RawVideoEncoder.
        session
            .handle_incoming_wire_message(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 800,
                height: 600,
                scale_factor: 1.0,
            }))
            .await
            .expect("800x600 ResizeRequest should queue cleanly");
        let un_decimated_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_800x600_frame = false;
        while !saw_800x600_frame {
            let remaining = un_decimated_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for un-decimated 800x600 VideoFrameMessage"
            );
            let msg = tokio::time::timeout(remaining, video_rx.recv())
                .await
                .expect("Timed out waiting for 800x600 video frame")
                .expect("video_rx closed");
            if let WireMessage::Video(v) = msg
                && v.width == 800
                && v.height == 600
            {
                assert_eq!(v.payload.len(), 800 * 600 * 4);
                saw_800x600_frame = true;
            }
        }

        session.stop();
    }

    #[tokio::test]
    async fn test_layout_sink_tracks_captured_monitor_across_resize_and_external_os_changes() {
        struct MultiMonitorMockCapturer {
            monitors: Arc<std::sync::Mutex<Vec<MonitorInfo>>>,
            captured_display_id: u32,
            frame_index: u64,
        }

        impl FrameCapturer for MultiMonitorMockCapturer {
            fn backend_type(&self) -> CaptureBackendType {
                CaptureBackendType::WaylandPipeWire
            }

            fn is_live_display(&self) -> bool {
                false
            }

            fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
                Ok(self.monitors.lock().unwrap().clone())
            }

            fn apply_resize_request(
                &mut self,
                monitor_id: u32,
                width: u32,
                height: u32,
                scale_factor: f32,
            ) -> Result<ResizeOutcome> {
                let mut monitors = self.monitors.lock().unwrap();
                if let Some(target) = monitors.iter_mut().find(|m| m.monitor_id == monitor_id) {
                    target.width = width;
                    target.height = height;
                    target.scale_factor = scale_factor;
                }
                Ok(ResizeOutcome::Applied(monitors.clone()))
            }

            fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
                self.frame_index += 1;
                let width = 64u32;
                let height = 36u32;
                let stride = width * 4;
                Ok(CapturedFrame {
                    frame_index: self.frame_index,
                    timestamp_us: self.frame_index.saturating_mul(16_667),
                    display_id: self.captured_display_id,
                    width,
                    height,
                    stride,
                    pixel_format: PixelFormat::Bgra8,
                    data: vec![0x80; (stride * height) as usize],
                    is_dmabuf_or_metal_handle: false,
                })
            }
        }

        let initial_monitors = vec![
            MonitorInfo {
                monitor_id: 1,
                name: "Primary".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                refresh_rate_hz: 60,
                is_primary: true,
            },
            MonitorInfo {
                monitor_id: 2,
                name: "Secondary".to_string(),
                x: 1920,
                y: 0,
                width: 1280,
                height: 720,
                scale_factor: 1.0,
                refresh_rate_hz: 60,
                is_primary: false,
            },
        ];

        // Verify resolve_captured_monitor_id precedence directly.
        assert_eq!(
            resolve_captured_monitor_id(&initial_monitors, Some(2), 0),
            2
        );
        assert_eq!(resolve_captured_monitor_id(&initial_monitors, None, 1), 2);
        assert_eq!(
            resolve_captured_monitor_id(&initial_monitors, Some(9), 5),
            9
        );
        assert_eq!(resolve_captured_monitor_id(&initial_monitors, None, 5), 1);
        assert_eq!(resolve_captured_monitor_id(&[], None, 1), 2);

        type RecordedLayoutCalls = Arc<std::sync::Mutex<Vec<(Vec<MonitorInfo>, u32)>>>;
        let shared_monitors = Arc::new(std::sync::Mutex::new(initial_monitors));
        let recorded: RecordedLayoutCalls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_sink = recorded.clone();
        let layout_sink: LayoutSink = Arc::new(move |monitors, active_monitor_id| {
            recorded_sink
                .lock()
                .unwrap()
                .push((monitors, active_monitor_id));
        });

        let mut session = HostSessionEngine::new(
            "layout-sink-tracking".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig {
                target_fps: 60,
                ..EncoderConfig::default()
            },
        )
        .expect("HostSessionEngine::new should succeed");
        session.output_index = 1;
        session.layout_sink = Some(layout_sink);
        *session.capturer.lock().await = Box::new(MultiMonitorMockCapturer {
            monitors: shared_monitors.clone(),
            captured_display_id: 2,
            frame_index: 0,
        });

        let (outgoing_tx, mut outgoing_rx) = mpsc::channel(64);
        let (video_tx, mut video_rx) = mpsc::channel(64);
        session
            .run_capture_loop_with_video(outgoing_tx, video_tx)
            .await
            .expect("run_capture_loop_with_video should succeed");

        // Wait for initial DisplayLayout and verify initial layout_sink recorded monitor 2.
        let initial_msg = tokio::time::timeout(Duration::from_secs(3), outgoing_rx.recv())
            .await
            .expect("Timed out waiting for initial DisplayLayout")
            .expect("outgoing_rx closed");
        assert!(matches!(
            initial_msg,
            WireMessage::Topology(TopologyMessage::DisplayLayout { ref monitors })
                if monitors.len() == 2
        ));
        {
            let calls = recorded.lock().unwrap();
            assert!(
                !calls.is_empty(),
                "layout_sink must be invoked on initial non-empty monitors"
            );
            assert_eq!(calls[0].1, 2);
        }

        // Wait for at least one captured frame so last_captured_display_id is populated as 2.
        let first_frame = tokio::time::timeout(Duration::from_secs(3), video_rx.recv())
            .await
            .expect("Timed out waiting for initial captured video frame")
            .expect("video_rx closed");
        assert!(matches!(
            first_frame,
            WireMessage::Video(ref v) if v.monitor_id == 2
        ));

        // (a) ResizeRequest targeting monitor_id = 1 must NOT overwrite layout_sink's active_monitor_id (2).
        session
            .handle_incoming_wire_message(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 1600,
                height: 900,
                scale_factor: 1.0,
            }))
            .await
            .expect("ResizeRequest should queue cleanly");

        let resize_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_resized_layout = false;
        while !saw_resized_layout {
            let remaining = resize_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for resized DisplayLayout"
            );
            let msg = tokio::time::timeout(remaining, outgoing_rx.recv())
                .await
                .expect("Timed out waiting for resized DisplayLayout")
                .expect("outgoing_rx closed");
            if let WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) = msg
                && monitors
                    .iter()
                    .any(|m| m.monitor_id == 1 && m.width == 1600 && m.height == 900)
            {
                saw_resized_layout = true;
            }
        }
        {
            let calls = recorded.lock().unwrap();
            let (last_monitors, last_active_id) = calls.last().expect("recorded calls non-empty");
            assert_eq!(
                *last_active_id, 2,
                "layout_sink must retain captured monitor_id 2 after ResizeRequest for monitor 1"
            );
            assert!(
                last_monitors
                    .iter()
                    .any(|m| m.monitor_id == 1 && m.width == 1600 && m.height == 900),
                "layout_sink must receive resized monitor geometry"
            );
            assert!(
                calls.iter().all(|(_, id)| *id == 2),
                "layout_sink must never be called with non-captured monitor_id 1"
            );
        }

        // (b) Mutate enumerate_monitors() externally with no ResizeRequest and verify both
        // outgoing_rx topology diff and layout_sink update with active_monitor_id == 2.
        let calls_before_external = recorded.lock().unwrap().len();
        {
            let mut monitors = shared_monitors.lock().unwrap();
            if let Some(m2) = monitors.iter_mut().find(|m| m.monitor_id == 2) {
                m2.width = 2560;
                m2.height = 1440;
            }
        }

        let external_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_external_diff = false;
        while !saw_external_diff {
            let remaining = external_deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for external OS topology diff"
            );
            let msg = tokio::time::timeout(remaining, outgoing_rx.recv())
                .await
                .expect("Timed out waiting for external OS topology diff")
                .expect("outgoing_rx closed");
            if let WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) = msg
                && monitors
                    .iter()
                    .any(|m| m.monitor_id == 2 && m.width == 2560 && m.height == 1440)
            {
                saw_external_diff = true;
            }
        }
        {
            let calls = recorded.lock().unwrap();
            assert!(
                calls.len() > calls_before_external,
                "layout_sink must be invoked on external OS monitor change"
            );
            let (last_monitors, last_active_id) = calls.last().expect("recorded calls non-empty");
            assert_eq!(
                *last_active_id, 2,
                "layout_sink must keep active_monitor_id == 2 after external OS monitor change"
            );
            assert!(
                last_monitors
                    .iter()
                    .any(|m| m.monitor_id == 2 && m.width == 2560 && m.height == 1440),
                "layout_sink must receive externally updated monitor geometry"
            );
        }

        session.stop();
    }
}
