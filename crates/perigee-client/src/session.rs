//! Client Session Pipeline Demuxer, Sequence Gap `LossReport` & `FrameAck` Feedback Loop.
//!
//! Coordinates incoming wire packet demuxing (`HandshakeMessage`, `TopologyMessage`, `VideoFrameMessage`,
//! `AudioFrameMessage`, `ControlMessage`, `VirtualChannelMessage`), video sequence gap detection for
//! instant IDR keyframe recovery (`ControlMessage::LossReport`), microsecond `ControlMessage::FrameAck`
//! telemetry, and outbound peripheral input event forwarding.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, mpsc, watch};
use tracing::{debug, error, info, warn};

use anyhow::{Context, Result, bail};
pub use perigee_channels::{
    ClipboardBackend, ClipboardChannelHandler, ClipboardContent, ClipboardImage,
    MemoryClipboardBackend, MemoryClipboardHandle, VirtualChannelManager,
};
use perigee_protocol::{
    AudioCodec, ControlMessage, ElementState, HandshakeMessage, InputEvent, KeyModifiers,
    MonitorInfo, MouseButtonCode, TopologyMessage, VideoCodec, VirtualChannelMessage, WireMessage,
};

use crate::audio::ClientAudioBuffer;
use crate::decode::{ClientVideoDecoder, VideoDecoder};
use crate::render::DecodedFrameSurface;

/// Upper bound on frame IDs listed in one `LossReport`; a larger gap still forces a keyframe.
pub const MAX_LOSS_REPORT_FRAMES: usize = 64;

/// Bounded capacity of the queue decoupling inbound virtual-channel routing from `demux_loop`.
const INBOUND_CHANNEL_QUEUE_CAPACITY: usize = 16;

/// Session configuration options supplied during viewer initialization.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub profile_id: String,
    pub host_address: String,
    pub vpn_adapter_binding: Option<String>,
    pub enable_audio: bool,
    pub enable_microphone: bool,
    pub enable_clipboard: bool,
    pub max_target_fps: u32,
    pub preferred_video_codec: VideoCodec,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            profile_id: String::from("default"),
            host_address: String::from("127.0.0.1:4433"),
            vpn_adapter_binding: None,
            enable_audio: true,
            enable_microphone: false,
            enable_clipboard: true,
            max_target_fps: 60,
            preferred_video_codec: VideoCodec::AV1,
        }
    }
}

impl SessionConfig {
    /// Returns the deduplicated list of video codecs supported on the current OS, with
    /// `self.preferred_video_codec` promoted to index 0 when supported.
    pub fn resolved_supported_codecs(&self) -> Vec<VideoCodec> {
        let supported = ClientVideoDecoder::supported_codecs();
        let mut resolved = Vec::with_capacity(supported.len());
        if supported.contains(&self.preferred_video_codec) {
            resolved.push(self.preferred_video_codec);
        }
        for codec in supported {
            if !resolved.contains(&codec) {
                resolved.push(codec);
            }
        }
        resolved
    }
}

/// Dynamic metrics captured during an active remote session.
#[derive(Debug, Clone, Default)]
pub struct SessionMetrics {
    pub current_fps: f32,
    pub rtt_ms: f32,
    pub decode_latency_us: u32,
    pub render_latency_us: u32,
    pub total_video_frames_received: u64,
    pub total_bytes_received: u64,
    pub packet_loss_rate: f32,
}

/// Represents the active state of a remote session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Authenticating,
    Active,
    /// Emitted by reconnect loops during bounded exponential backoff between connection attempts.
    Reconnecting {
        attempt: u32,
        reason: String,
    },
    Terminated {
        reason: String,
    },
}

struct DemuxContext {
    video_tx: mpsc::Sender<DecodedFrameSurface>,
    wire_tx_feedback: mpsc::Sender<WireMessage>,
    metrics: Arc<Mutex<SessionMetrics>>,
    audio_buffer: Arc<Mutex<ClientAudioBuffer>>,
    enable_audio: bool,
    enable_clipboard: bool,
    channel_manager: Arc<VirtualChannelManager>,
    inbound_channel_tx: Option<mpsc::Sender<VirtualChannelMessage>>,
    state_tx: watch::Sender<SessionState>,
    topology_tx: watch::Sender<Vec<MonitorInfo>>,
}

/// Applies an inbound [`TopologyMessage`] to the client's cached monitor list, returning `true`
/// when the monitor layout changed and subscribers should be notified.
fn apply_topology_message(monitors: &mut Vec<MonitorInfo>, msg: &TopologyMessage) -> bool {
    match msg {
        TopologyMessage::DisplayLayout { monitors: next } => {
            if monitors == next {
                false
            } else {
                monitors.clone_from(next);
                true
            }
        }
        TopologyMessage::DisplayAdded(info) => {
            if let Some(existing) = monitors
                .iter_mut()
                .find(|m| m.monitor_id == info.monitor_id)
            {
                *existing = info.clone();
            } else {
                monitors.push(info.clone());
            }
            true
        }
        TopologyMessage::DisplayRemoved { monitor_id } => {
            let before = monitors.len();
            monitors.retain(|m| m.monitor_id != *monitor_id);
            monitors.len() != before
        }
        TopologyMessage::ResizeRequest { .. } => false,
    }
}

/// Main Session Controller for managing a single active remote desktop connection.
///
/// Session lifecycle progresses through `Connecting` → `Authenticating` → `Active` → `Terminated`.
/// [`crate::bridge::QuicSessionBridge::disconnect`] (or [`crate::connect::ClientSession::disconnect`])
/// is the only teardown path.
pub struct ClientSessionPipeline {
    pub config: SessionConfig,
    pub state: watch::Sender<SessionState>,
    pub metrics: Arc<Mutex<SessionMetrics>>,
    pub audio_buffer: Arc<Mutex<ClientAudioBuffer>>,
    pub channel_manager: Arc<VirtualChannelManager>,
    pub channel_messages_routed: Arc<AtomicU64>,
    pub wire_tx: mpsc::Sender<WireMessage>,
    pub video_frame_tx: mpsc::Sender<DecodedFrameSurface>,
    pub input_event_tx: mpsc::Sender<InputEvent>,
    topology_tx: watch::Sender<Vec<MonitorInfo>>,
    tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl ClientSessionPipeline {
    /// Spawns a new client session pipeline and hooks into transport & rendering channels.
    pub fn spawn(
        config: SessionConfig,
        wire_rx: mpsc::Receiver<WireMessage>,
        wire_tx: mpsc::Sender<WireMessage>,
    ) -> (
        Self,
        watch::Receiver<SessionState>,
        mpsc::Receiver<DecodedFrameSurface>,
        mpsc::Sender<InputEvent>,
    ) {
        let channel_manager = Arc::new(if config.enable_clipboard {
            VirtualChannelManager::new()
        } else {
            VirtualChannelManager::new_in_memory()
        });
        Self::spawn_with_channel_manager(config, wire_rx, wire_tx, channel_manager)
    }

    /// Spawns a new client session pipeline using the supplied [`VirtualChannelManager`].
    pub fn spawn_with_channel_manager(
        config: SessionConfig,
        wire_rx: mpsc::Receiver<WireMessage>,
        wire_tx: mpsc::Sender<WireMessage>,
        channel_manager: Arc<VirtualChannelManager>,
    ) -> (
        Self,
        watch::Receiver<SessionState>,
        mpsc::Receiver<DecodedFrameSurface>,
        mpsc::Sender<InputEvent>,
    ) {
        Self::spawn_with_decoder::<ClientVideoDecoder>(config, wire_rx, wire_tx, channel_manager)
    }

    fn spawn_with_decoder<D: VideoDecoder + Default + 'static>(
        config: SessionConfig,
        wire_rx: mpsc::Receiver<WireMessage>,
        wire_tx: mpsc::Sender<WireMessage>,
        channel_manager: Arc<VirtualChannelManager>,
    ) -> (
        Self,
        watch::Receiver<SessionState>,
        mpsc::Receiver<DecodedFrameSurface>,
        mpsc::Sender<InputEvent>,
    ) {
        let (state_tx, state_rx) = watch::channel(SessionState::Connecting);
        let (topology_tx, _topology_rx) = watch::channel(Vec::new());
        let (video_tx, video_rx) = mpsc::channel(128);
        let (input_tx, mut input_rx) = mpsc::channel(256);
        let metrics = Arc::new(Mutex::new(SessionMetrics::default()));
        let audio_buffer = Arc::new(Mutex::new(ClientAudioBuffer::default()));
        let channel_messages_routed = Arc::new(AtomicU64::new(0));

        // Optional inbound virtual-channel worker decoupling blocking clipboard I/O from demux_loop
        let (inbound_channel_tx, inbound_channel_handle) = if config.enable_clipboard {
            let (tx, mut rx) =
                mpsc::channel::<VirtualChannelMessage>(INBOUND_CHANNEL_QUEUE_CAPACITY);
            let mut state_inbound_rx = state_rx.clone();
            let channel_manager_inbound = channel_manager.clone();
            let routed_counter = channel_messages_routed.clone();
            let handle = tokio::spawn(async move {
                let wait_terminated = async {
                    loop {
                        if matches!(
                            *state_inbound_rx.borrow_and_update(),
                            SessionState::Terminated { .. }
                        ) {
                            break;
                        }
                        if state_inbound_rx.changed().await.is_err() {
                            break;
                        }
                    }
                };
                let route_messages = async {
                    while let Some(vc_msg) = rx.recv().await {
                        match channel_manager_inbound.route_channel_message(vc_msg).await {
                            Ok(()) => {
                                routed_counter.fetch_add(1, Ordering::SeqCst);
                            }
                            Err(e) => {
                                warn!(
                                    error = %e,
                                    "Failed to route incoming virtual channel message"
                                );
                            }
                        }
                    }
                };
                tokio::select! {
                    biased;
                    _ = wait_terminated => {}
                    _ = route_messages => {}
                }
            });
            (Some(tx), Some(handle))
        } else {
            (None, None)
        };

        // Task 1: Demux incoming wire messages from transport
        let demux_ctx = DemuxContext {
            video_tx: video_tx.clone(),
            wire_tx_feedback: wire_tx.clone(),
            metrics: metrics.clone(),
            audio_buffer: audio_buffer.clone(),
            enable_audio: config.enable_audio,
            enable_clipboard: config.enable_clipboard,
            channel_manager: channel_manager.clone(),
            inbound_channel_tx,
            state_tx: state_tx.clone(),
            topology_tx: topology_tx.clone(),
        };
        let demux_handle = tokio::spawn(async move {
            Self::demux_loop::<D>(wire_rx, demux_ctx).await;
        });

        // Task 2: Outbound input capture event queue
        let wire_tx_input = wire_tx.clone();
        let mut state_input_rx = state_rx.clone();
        let input_handle = tokio::spawn(async move {
            let wait_terminated = async {
                loop {
                    if matches!(
                        *state_input_rx.borrow_and_update(),
                        SessionState::Terminated { .. }
                    ) {
                        break;
                    }
                    if state_input_rx.changed().await.is_err() {
                        break;
                    }
                }
            };
            let forward_input = async {
                while let Some(input) = input_rx.recv().await {
                    let msg = WireMessage::Input(input);
                    if let Err(e) = wire_tx_input.send(msg).await {
                        error!("Failed to dispatch input event over QUIC transport: {e}");
                        break;
                    }
                }
            };
            tokio::select! {
                _ = wait_terminated => {}
                _ = forward_input => {}
            }
        });

        // Task 3: Initial Handshake sequence over QUIC
        let wire_tx_handshake = wire_tx.clone();
        let state_handshake = state_tx.clone();
        let config_handshake = config.clone();
        let hello_handle = tokio::spawn(async move {
            info!(
                "Initiating session handshake with target {}",
                config_handshake.host_address
            );
            let handshake = WireMessage::Handshake(HandshakeMessage::ClientHello {
                protocol_version: 1,
                client_id: String::from("perigee-client-v0.1"),
                client_name: String::from(get_platform_client_name()),
                supported_codecs: config_handshake.resolved_supported_codecs(),
            });
            if wire_tx_handshake.send(handshake).await.is_ok() {
                state_handshake.send_if_modified(|state| {
                    if *state == SessionState::Connecting {
                        *state = SessionState::Authenticating;
                        true
                    } else {
                        false
                    }
                });
            }
        });

        let mut tasks = vec![demux_handle, input_handle, hello_handle];
        if let Some(handle) = inbound_channel_handle {
            tasks.push(handle);
        }

        // Task 4 (optional): Local clipboard monitor lifecycle gated on Active -> Terminated
        if config.enable_clipboard {
            let mut state_clip_rx = state_rx.clone();
            let channel_manager_clip = channel_manager.clone();
            let wire_tx_clip = wire_tx.clone();
            let clip_handle = tokio::spawn(async move {
                loop {
                    match &*state_clip_rx.borrow_and_update() {
                        SessionState::Active => break,
                        SessionState::Terminated { .. } => return,
                        _ => {}
                    }
                    if state_clip_rx.changed().await.is_err() {
                        return;
                    }
                }

                let (clip_stop_tx, clip_stop_rx) = watch::channel(false);
                let monitor_handle = channel_manager_clip
                    .clipboard_handler
                    .start_clipboard_monitor(wire_tx_clip, clip_stop_rx);

                loop {
                    if matches!(
                        *state_clip_rx.borrow_and_update(),
                        SessionState::Terminated { .. }
                    ) {
                        break;
                    }
                    if state_clip_rx.changed().await.is_err() {
                        break;
                    }
                }

                let _ = clip_stop_tx.send(true);
                let _ = monitor_handle.await;
            });
            tasks.push(clip_handle);
        }

        let pipeline = Self {
            config,
            state: state_tx,
            metrics,
            audio_buffer,
            channel_manager,
            channel_messages_routed,
            wire_tx,
            video_frame_tx: video_tx,
            input_event_tx: input_tx.clone(),
            topology_tx,
            tasks: std::sync::Mutex::new(tasks),
        };

        (pipeline, state_rx, video_rx, input_tx)
    }

    /// Returns the number of incoming virtual channel messages successfully routed.
    pub fn channel_messages_routed(&self) -> u64 {
        self.channel_messages_routed.load(Ordering::SeqCst)
    }

    pub(crate) fn take_tasks(&self) -> Vec<tokio::task::JoinHandle<()>> {
        match self.tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }

    pub(crate) fn tasks_finished(&self) -> bool {
        let guard = match self.tasks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        !guard.is_empty() && guard.iter().all(tokio::task::JoinHandle::is_finished)
    }

    /// Asynchronous demuxing loop for incoming wire packets.
    async fn demux_loop<D: VideoDecoder + Default + 'static>(
        mut wire_rx: mpsc::Receiver<WireMessage>,
        ctx: DemuxContext,
    ) {
        let DemuxContext {
            video_tx,
            wire_tx_feedback,
            metrics,
            audio_buffer,
            enable_audio,
            enable_clipboard,
            channel_manager,
            inbound_channel_tx,
            state_tx,
            topology_tx,
        } = ctx;
        let mut frame_count = 0u64;
        let mut expected_frame_id: Option<u64> = None;
        let mut last_fps_check = Instant::now();
        let mut state_rx = state_tx.subscribe();

        let wait_terminated = async {
            loop {
                if matches!(
                    *state_rx.borrow_and_update(),
                    SessionState::Terminated { .. }
                ) {
                    break;
                }
                if state_rx.changed().await.is_err() {
                    break;
                }
            }
        };

        let process_messages = async {
            let mut decoder = D::default();
            while let Some(msg) = wire_rx.recv().await {
                match msg {
                    WireMessage::Handshake(h) => {
                        info!(?h, "Handshake update received");
                        match h {
                            HandshakeMessage::AuthResponse { success: true, .. } => {
                                if enable_clipboard {
                                    channel_manager
                                        .clipboard_handler
                                        .seed_local_clipboard()
                                        .await;
                                }
                                let _ = state_tx.send(SessionState::Active);
                            }
                            HandshakeMessage::AuthResponse {
                                success: false,
                                error_message,
                                ..
                            } => {
                                let _ = state_tx.send(SessionState::Terminated {
                                    reason: error_message
                                        .unwrap_or_else(|| "authentication rejected".into()),
                                });
                                break;
                            }
                            _ => {}
                        }
                    }
                    WireMessage::Topology(t) => {
                        info!(?t, "Host display topology updated");
                        topology_tx
                            .send_if_modified(|monitors| apply_topology_message(monitors, &t));
                    }
                    WireMessage::Video(frame) => {
                        let frame_idx = frame.frame_id;
                        let monitor_id = frame.monitor_id;
                        let payload_len = frame.payload.len() as u64;

                        // Detect sequence gaps and emit instant LossReport for IDR keyframe recovery
                        if let Some(expected) = expected_frame_id {
                            if frame_idx > expected {
                                let missing = (expected..frame_idx)
                                    .take(MAX_LOSS_REPORT_FRAMES)
                                    .collect::<Vec<u64>>();
                                warn!(
                                    gap = frame_idx - expected,
                                    reported = missing.len(),
                                    "Detected video frame sequence gap; sending LossReport"
                                );
                                let _ = wire_tx_feedback
                                    .send(WireMessage::Control(ControlMessage::LossReport {
                                        missing_frames: missing,
                                    }))
                                    .await;
                            } else if frame_idx < expected {
                                debug!(frame_idx, expected, "late or duplicate video frame");
                            }
                        }
                        expected_frame_id = Some(
                            expected_frame_id
                                .unwrap_or(0)
                                .max(frame_idx.saturating_add(1)),
                        );

                        let decode_start = Instant::now();
                        let decode_result = if frame.codec == VideoCodec::RawBgra {
                            decoder.decode_optional(&frame)
                        } else {
                            let mut active_decoder = decoder;
                            match tokio::task::spawn_blocking(move || {
                                let res = active_decoder.decode_optional(&frame);
                                (active_decoder, res)
                            })
                            .await
                            {
                                Ok((returned_decoder, res)) => {
                                    decoder = returned_decoder;
                                    res
                                }
                                Err(join_err) => {
                                    decoder = D::default();
                                    Err(anyhow::anyhow!(
                                        "video decoder task failed to join: {join_err}"
                                    ))
                                }
                            }
                        };
                        let decoded_surface = match decode_result {
                            Ok(Some(surface)) => surface,
                            Ok(None) => {
                                debug!(
                                    frame_id = frame_idx,
                                    "Video decoder buffered frame pending more input; deferring output"
                                );
                                continue;
                            }
                            Err(e) => {
                                warn!(
                                    frame_id = frame_idx,
                                    error = %e,
                                    "Failed to decode video frame"
                                );
                                let _ = wire_tx_feedback
                                    .send(WireMessage::Control(ControlMessage::LossReport {
                                        missing_frames: vec![frame_idx],
                                    }))
                                    .await;
                                continue;
                            }
                        };
                        let decode_dur = decode_start.elapsed().as_micros() as u32;

                        if video_tx.send(decoded_surface).await.is_ok() {
                            frame_count += 1;
                            let render_dur = decode_start.elapsed().as_micros() as u32;

                            {
                                let mut m = metrics.lock().await;
                                m.total_video_frames_received += 1;
                                m.total_bytes_received += payload_len;
                                m.decode_latency_us = decode_dur;
                                m.render_latency_us = render_dur;

                                if last_fps_check.elapsed() >= Duration::from_secs(1) {
                                    m.current_fps =
                                        frame_count as f32 / last_fps_check.elapsed().as_secs_f32();
                                    frame_count = 0;
                                    last_fps_check = Instant::now();
                                }
                            }

                            let ack = WireMessage::Control(ControlMessage::FrameAck {
                                frame_id: frame_idx,
                                monitor_id,
                                render_delay_us: render_dur,
                            });
                            let _ = wire_tx_feedback.send(ack).await;
                        }
                    }
                    WireMessage::Audio(audio) => {
                        let payload_len = audio.payload.len() as u64;
                        debug!(
                            payload_bytes = payload_len,
                            codec = ?audio.codec,
                            "Low-latency audio frame received"
                        );
                        {
                            let mut m = metrics.lock().await;
                            m.total_bytes_received += payload_len;
                        }
                        if enable_audio {
                            let mut buf = audio_buffer.lock().await;
                            if let Err(e) = buf.push_frame(audio) {
                                warn!(error = %e, "Dropped incoming audio frame");
                            }
                        }
                    }
                    WireMessage::Control(ctrl) => match ctrl {
                        ControlMessage::BandwidthEstimate { rtt_ms, .. } => {
                            let mut m = metrics.lock().await;
                            m.rtt_ms = rtt_ms;
                        }
                        ControlMessage::LossReport { missing_frames } => {
                            warn!(
                                missing = missing_frames.len(),
                                first = ?missing_frames.first(),
                                last = ?missing_frames.last(),
                                "Loss report received from host"
                            );
                        }
                        _ => {}
                    },
                    WireMessage::Channel(vc_msg) => {
                        if !enable_clipboard {
                            debug!(
                                "Ignoring virtual channel message because clipboard sync is disabled"
                            );
                        } else if !matches!(*state_tx.borrow(), SessionState::Active) {
                            debug!(
                                state = ?*state_tx.borrow(),
                                "Ignoring premature virtual channel message before SessionState::Active"
                            );
                        } else if let Some(tx) = inbound_channel_tx.as_ref() {
                            match tx.try_send(vc_msg) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    warn!(
                                        capacity = INBOUND_CHANNEL_QUEUE_CAPACITY,
                                        "Inbound virtual channel queue full; dropping message to avoid stalling demux_loop"
                                    );
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    debug!(
                                        "Inbound virtual channel worker closed; dropping virtual channel message"
                                    );
                                }
                            }
                        }
                    }
                    WireMessage::Input(_) => {}
                }
            }
        };

        tokio::select! {
            _ = wait_terminated => {}
            _ = process_messages => {}
        }
    }

    /// Packages and dispatches a client microphone audio frame (`ClientToHostMicrophone`) over the session wire channel.
    pub async fn send_microphone_frame(
        &self,
        stream_id: u32,
        timestamp_us: u64,
        codec: AudioCodec,
        payload: Vec<u8>,
    ) -> Result<()> {
        if !self.config.enable_microphone {
            bail!("Microphone passthrough is disabled in SessionConfig");
        }
        let frame =
            ClientAudioBuffer::build_microphone_frame(stream_id, timestamp_us, codec, payload)?;
        self.wire_tx
            .send(WireMessage::Audio(frame))
            .await
            .context("Failed to send microphone audio frame over session wire channel")
    }

    /// Helper to inject mouse move events into the input channel
    pub async fn send_mouse_move(&self, monitor_id: u32, x: f64, y: f64, is_absolute: bool) {
        let _ = self
            .input_event_tx
            .send(InputEvent::MouseMove {
                monitor_id,
                x,
                y,
                is_absolute,
            })
            .await;
    }

    /// Helper to inject mouse button events
    pub async fn send_mouse_button(
        &self,
        button: MouseButtonCode,
        state: ElementState,
        x: f64,
        y: f64,
    ) {
        let _ = self
            .input_event_tx
            .send(InputEvent::MouseButton {
                button,
                state,
                x,
                y,
            })
            .await;
    }

    /// Subscribes to live host display topology updates received over the session wire channel.
    pub fn subscribe_topology(&self) -> watch::Receiver<Vec<MonitorInfo>> {
        self.topology_tx.subscribe()
    }

    /// Returns a snapshot of the latest host monitor layout received by the session pipeline.
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.topology_tx.borrow().clone()
    }

    /// Sends a [`TopologyMessage::ResizeRequest`] to the host over the session wire channel.
    pub async fn send_resize_request(
        &self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<()> {
        self.wire_tx
            .send(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id,
                width,
                height,
                scale_factor,
            }))
            .await
            .context("Failed to send display resize request over session wire channel")
    }

    /// Attempts to enqueue a [`TopologyMessage::ResizeRequest`] without blocking, returning `true`
    /// if the message was queued onto the outbound wire channel.
    pub fn try_send_resize_request(
        &self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> bool {
        self.wire_tx
            .try_send(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id,
                width,
                height,
                scale_factor,
            }))
            .is_ok()
    }

    /// Helper to inject keypress events with platform modifier awareness
    pub async fn send_key_event(
        &self,
        key_code: u32,
        scancode: u32,
        state: ElementState,
        modifiers: KeyModifiers,
    ) {
        let _ = self
            .input_event_tx
            .send(InputEvent::KeyEvent {
                key_code,
                scancode,
                state,
                modifiers,
            })
            .await;
    }
}

/// Returns the platform-specific viewer client descriptor reported during `ClientHello`.
pub fn get_platform_client_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Perigee macOS Client (Metal)"
    } else if cfg!(target_os = "windows") {
        "Perigee Windows Client (DirectX 12)"
    } else {
        "Perigee Linux Client (Wayland/COSMIC)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perigee_protocol::{ClipboardPayload, PixelFormat, VideoFrameMessage};

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    async fn with_timeout<F, T>(label: &str, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        tokio::time::timeout(TEST_TIMEOUT, fut)
            .await
            .unwrap_or_else(|_| panic!("timed out after {TEST_TIMEOUT:?} waiting for {label}"))
    }

    #[tokio::test]
    async fn test_client_pipeline_handshake_and_loss_detection() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (pipeline, _state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        // 1. Expect initial ClientHello from pipeline
        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        // 2. Send Frame 1 and Frame 3 (skipping Frame 2) to trigger LossReport
        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: 1,
                monitor_id: 1,
                timestamp_us: 1000,
                codec: VideoCodec::RawBgra,
                is_keyframe: true,
                width: 1920,
                height: 1080,
                stride: 1920 * 4,
                format: PixelFormat::Bgra8,
                payload: vec![0xAA; 64],
            }))
            .await
            .unwrap();

        let decoded_1 = with_timeout("decoded frame 1", video_rx.recv())
            .await
            .unwrap();
        assert_eq!(decoded_1.frame_index, 1);

        let ack_1 = with_timeout("FrameAck 1", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            ack_1,
            WireMessage::Control(ControlMessage::FrameAck { frame_id: 1, .. })
        ));

        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: 3,
                monitor_id: 1,
                timestamp_us: 2000,
                codec: VideoCodec::RawBgra,
                is_keyframe: false,
                width: 1920,
                height: 1080,
                stride: 1920 * 4,
                format: PixelFormat::Bgra8,
                payload: vec![0xBB; 64],
            }))
            .await
            .unwrap();

        let loss_msg = with_timeout("LossReport", client_to_host_rx.recv())
            .await
            .unwrap();
        assert_eq!(
            loss_msg,
            WireMessage::Control(ControlMessage::LossReport {
                missing_frames: vec![2],
            })
        );

        let decoded_3 = with_timeout("decoded frame 3", video_rx.recv())
            .await
            .unwrap();
        assert_eq!(decoded_3.frame_index, 3);

        let ack_3 = with_timeout("FrameAck 3", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            ack_3,
            WireMessage::Control(ControlMessage::FrameAck { frame_id: 3, .. })
        ));

        let m = pipeline.metrics.lock().await;
        assert_eq!(m.total_video_frames_received, 2);
        assert_eq!(m.total_bytes_received, 128);
    }

    #[tokio::test]
    async fn test_client_pipeline_auth_transition_bandwidth_and_input_forwarding() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (pipeline, mut state_rx, _video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        // Drain initial ClientHello
        let _hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        with_timeout("SessionState::Authenticating", async {
            while *state_rx.borrow_and_update() != SessionState::Authenticating {
                state_rx.changed().await.unwrap();
            }
        })
        .await;
        assert_eq!(*state_rx.borrow(), SessionState::Authenticating);

        // Verify AuthResponse transitions session state to Active
        host_to_client_tx
            .send(WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                session_token: Some(String::from("tok-123")),
                error_message: None,
            }))
            .await
            .unwrap();

        with_timeout("SessionState::Active", async {
            while *state_rx.borrow_and_update() != SessionState::Active {
                state_rx.changed().await.unwrap();
            }
        })
        .await;
        assert_eq!(*state_rx.borrow(), SessionState::Active);

        // Verify BandwidthEstimate updates SessionMetrics::rtt_ms
        host_to_client_tx
            .send(WireMessage::Control(ControlMessage::BandwidthEstimate {
                bytes_per_sec: 25_000_000,
                rtt_ms: 4.25,
                jitter_ms: 0.5,
            }))
            .await
            .unwrap();

        // Dispatch input events and verify wire forwarding
        pipeline.send_mouse_move(1, 0.5, 0.25, true).await;
        let move_msg = with_timeout("MouseMove", client_to_host_rx.recv())
            .await
            .unwrap();
        assert_eq!(
            move_msg,
            WireMessage::Input(InputEvent::MouseMove {
                monitor_id: 1,
                x: 0.5,
                y: 0.25,
                is_absolute: true,
            })
        );

        pipeline
            .send_mouse_button(MouseButtonCode::Left, ElementState::Pressed, 0.5, 0.25)
            .await;
        let button_msg = with_timeout("MouseButton", client_to_host_rx.recv())
            .await
            .unwrap();
        assert_eq!(
            button_msg,
            WireMessage::Input(InputEvent::MouseButton {
                button: MouseButtonCode::Left,
                state: ElementState::Pressed,
                x: 0.5,
                y: 0.25,
            })
        );

        let mods = KeyModifiers {
            shift: true,
            ctrl: false,
            alt: false,
            logo: false,
        };
        pipeline
            .send_key_event(65, 30, ElementState::Pressed, mods)
            .await;
        let key_msg = with_timeout("KeyEvent", client_to_host_rx.recv())
            .await
            .unwrap();
        assert_eq!(
            key_msg,
            WireMessage::Input(InputEvent::KeyEvent {
                key_code: 65,
                scancode: 30,
                state: ElementState::Pressed,
                modifiers: mods,
            })
        );

        let m = pipeline.metrics.lock().await;
        assert!((m.rtt_ms - 4.25).abs() < f32::EPSILON);
    }

    fn make_test_video_frame(frame_id: u64) -> WireMessage {
        WireMessage::Video(VideoFrameMessage {
            frame_id,
            monitor_id: 1,
            timestamp_us: 1000,
            codec: VideoCodec::RawBgra,
            is_keyframe: frame_id == 1,
            width: 1920,
            height: 1080,
            stride: 1920 * 4,
            format: PixelFormat::Bgra8,
            payload: vec![0xAA; 64],
        })
    }

    #[tokio::test]
    async fn test_loss_report_is_bounded() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (_pipeline, _state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        host_to_client_tx
            .send(make_test_video_frame(1))
            .await
            .unwrap();
        let _ = with_timeout("decoded frame 1", video_rx.recv())
            .await
            .unwrap();
        let ack_1 = with_timeout("FrameAck 1", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            ack_1,
            WireMessage::Control(ControlMessage::FrameAck { frame_id: 1, .. })
        ));

        host_to_client_tx
            .send(make_test_video_frame(1_000_000))
            .await
            .unwrap();
        let _ = with_timeout("decoded frame 1_000_000", video_rx.recv())
            .await
            .unwrap();

        let loss_msg = with_timeout("LossReport", client_to_host_rx.recv())
            .await
            .unwrap();
        match loss_msg {
            WireMessage::Control(ControlMessage::LossReport { missing_frames }) => {
                assert_eq!(missing_frames.len(), MAX_LOSS_REPORT_FRAMES);
                assert_eq!(missing_frames[0], 2);
            }
            other => panic!("expected LossReport, got {other:?}"),
        }

        let ack_big = with_timeout("FrameAck 1_000_000", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            ack_big,
            WireMessage::Control(ControlMessage::FrameAck {
                frame_id: 1_000_000,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn test_out_of_order_frame_does_not_rewind() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (_pipeline, _state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        for frame_id in [1, 3, 2, 4] {
            host_to_client_tx
                .send(make_test_video_frame(frame_id))
                .await
                .unwrap();
            let decoded = with_timeout("decoded frame", video_rx.recv())
                .await
                .unwrap();
            assert_eq!(decoded.frame_index, frame_id);
        }

        let mut loss_reports = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(msg) = client_to_host_rx.recv().await {
                if let WireMessage::Control(ControlMessage::LossReport { missing_frames }) = msg {
                    loss_reports.push(missing_frames);
                }
            }
        })
        .await;

        assert_eq!(loss_reports, vec![vec![2]]);
    }

    #[tokio::test]
    async fn test_max_frame_id_does_not_overflow() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (_pipeline, _state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        for frame_id in [u64::MAX, 5] {
            host_to_client_tx
                .send(make_test_video_frame(frame_id))
                .await
                .unwrap();
            let decoded = with_timeout("decoded frame", video_rx.recv())
                .await
                .unwrap();
            assert_eq!(decoded.frame_index, frame_id);
        }

        for expected_ack_id in [u64::MAX, 5] {
            let msg = with_timeout("FrameAck", client_to_host_rx.recv())
                .await
                .unwrap();
            assert_eq!(
                msg,
                WireMessage::Control(ControlMessage::FrameAck {
                    frame_id: expected_ack_id,
                    monitor_id: 1,
                    render_delay_us: match msg {
                        WireMessage::Control(ControlMessage::FrameAck {
                            render_delay_us, ..
                        }) => render_delay_us,
                        _ => 0,
                    },
                })
            );
        }

        assert!(client_to_host_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_session_pipeline_handles_corrupt_av1_without_crashing() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (_pipeline, state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        #[cfg(target_os = "linux")]
        let corrupt_frame_count: u64 =
            u64::from(crate::decode::MAX_GST_CONSECUTIVE_BUFFERED_FRAMES) + 1;
        #[cfg(not(target_os = "linux"))]
        let corrupt_frame_count: u64 = 1;

        // Feed consecutive corrupt AV1 payloads to trigger LossReport within bounded buffering.
        for frame_id in 1..=corrupt_frame_count {
            host_to_client_tx
                .send(WireMessage::Video(VideoFrameMessage {
                    frame_id,
                    monitor_id: 1,
                    timestamp_us: frame_id * 1000,
                    codec: VideoCodec::AV1,
                    is_keyframe: frame_id == 1,
                    width: 64,
                    height: 64,
                    stride: 64,
                    format: PixelFormat::NV12,
                    payload: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22, 0x33],
                }))
                .await
                .unwrap();
        }

        let loss_msg = with_timeout(
            "LossReport after corrupt AV1 frame",
            client_to_host_rx.recv(),
        )
        .await
        .expect("client_to_host_rx closed unexpectedly");
        match loss_msg {
            WireMessage::Control(ControlMessage::LossReport { missing_frames }) => {
                assert_eq!(missing_frames.len(), 1);
                assert!(
                    (1..=corrupt_frame_count).contains(&missing_frames[0]),
                    "expected missing frame in 1..={corrupt_frame_count}, got {:?}",
                    missing_frames
                );
            }
            other => panic!("expected LossReport after corrupt AV1 frames, got {other:?}"),
        }
        assert!(
            !matches!(*state_rx.borrow(), SessionState::Terminated { .. }),
            "corrupt AV1 frame must not terminate the session"
        );

        let next_frame_id = corrupt_frame_count + 1;

        // Follow with a valid RawBgra frame and verify delivery
        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: next_frame_id,
                monitor_id: 1,
                timestamp_us: next_frame_id * 1000,
                codec: VideoCodec::RawBgra,
                is_keyframe: true,
                width: 4,
                height: 4,
                stride: 16,
                format: PixelFormat::Bgra8,
                payload: vec![0xCC; 64],
            }))
            .await
            .unwrap();

        let decoded = with_timeout("valid RawBgra frame", video_rx.recv())
            .await
            .expect("video_rx closed unexpectedly");
        assert_eq!(decoded.frame_index, next_frame_id);
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 4);
        assert_eq!(decoded.format, PixelFormat::Bgra8);
        assert_eq!(decoded.data, vec![0xCC; 64]);

        loop {
            let msg = with_timeout("FrameAck after corrupt AV1", client_to_host_rx.recv())
                .await
                .expect("client_to_host_rx closed unexpectedly");
            match msg {
                WireMessage::Control(ControlMessage::LossReport { missing_frames })
                    if missing_frames.len() == 1
                        && (1..=corrupt_frame_count).contains(&missing_frames[0]) =>
                {
                    continue;
                }
                WireMessage::Control(ControlMessage::FrameAck { frame_id, .. })
                    if frame_id == next_frame_id =>
                {
                    break;
                }
                other => panic!("expected FrameAck {next_frame_id}, got {other:?}"),
            }
        }
    }

    #[derive(Default)]
    struct MockBufferingDecoder;

    impl VideoDecoder for MockBufferingDecoder {
        fn decode(&mut self, _frame: &VideoFrameMessage) -> anyhow::Result<DecodedFrameSurface> {
            anyhow::bail!("unexpected direct decode() call; expected decode_optional()")
        }

        fn decode_optional(
            &mut self,
            frame: &VideoFrameMessage,
        ) -> anyhow::Result<Option<DecodedFrameSurface>> {
            if frame.frame_id == 1 {
                Ok(None)
            } else {
                Ok(Some(DecodedFrameSurface {
                    frame_index: frame.frame_id,
                    monitor_id: frame.monitor_id,
                    width: frame.width,
                    height: frame.height,
                    format: PixelFormat::Bgra8,
                    data: vec![0x5A; (frame.width * frame.height * 4) as usize],
                    timestamp_us: frame.timestamp_us,
                }))
            }
        }
    }

    #[tokio::test]
    async fn test_client_session_pipeline_handles_buffering_decoder_none_without_loss_report() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let (_pipeline, mut state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_decoder::<MockBufferingDecoder>(
                SessionConfig::default(),
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        host_to_client_tx
            .send(WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                error_message: None,
                session_token: Some("test-token".to_string()),
            }))
            .await
            .unwrap();
        with_timeout("Active state", async {
            loop {
                if *state_rx.borrow_and_update() == SessionState::Active {
                    break;
                }
                state_rx.changed().await.unwrap();
            }
        })
        .await;

        // Frame 1 is buffered by the decoder (returns Ok(None)): must produce neither LossReport
        // nor FrameAck, and must not deliver a frame to video_rx.
        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: 1,
                monitor_id: 1,
                timestamp_us: 1000,
                codec: VideoCodec::AV1,
                is_keyframe: true,
                width: 4,
                height: 4,
                stride: 4,
                format: PixelFormat::NV12,
                payload: vec![0x01, 0x02, 0x03, 0x04],
            }))
            .await
            .unwrap();

        // Frame 2 produces a decoded surface.
        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: 2,
                monitor_id: 1,
                timestamp_us: 2000,
                codec: VideoCodec::AV1,
                is_keyframe: false,
                width: 4,
                height: 4,
                stride: 4,
                format: PixelFormat::NV12,
                payload: vec![0x05, 0x06, 0x07, 0x08],
            }))
            .await
            .unwrap();

        let decoded = with_timeout("decoded frame 2", video_rx.recv())
            .await
            .expect("video_rx closed unexpectedly");
        assert_eq!(decoded.frame_index, 2);
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 4);
        assert_eq!(decoded.format, PixelFormat::Bgra8);
        assert_eq!(decoded.data, vec![0x5A; 64]);

        // Because client_to_host_rx is FIFO, receiving FrameAck { frame_id: 2 } immediately
        // proves frame 1 emitted neither LossReport nor FrameAck.
        let ack = with_timeout("FrameAck 2", client_to_host_rx.recv())
            .await
            .expect("client_to_host_rx closed unexpectedly");
        assert!(matches!(
            ack,
            WireMessage::Control(ControlMessage::FrameAck {
                frame_id: 2,
                monitor_id: 1,
                ..
            })
        ));
        assert!(client_to_host_rx.try_recv().is_err());
        assert_eq!(*state_rx.borrow(), SessionState::Active);
    }

    #[tokio::test]
    async fn test_client_pipeline_clipboard_routing_monitor_and_disable_flag() {
        // 1. Enabled path: clipboard monitor waits for Active, emits local updates,
        //    routes inbound payloads without echo-back, and drains cleanly on Terminated.
        {
            let handle = MemoryClipboardHandle::new();
            let handler = ClipboardChannelHandler::with_backend(Box::new(handle.backend()))
                .with_poll_interval(Duration::from_millis(20));
            let manager = Arc::new(VirtualChannelManager::with_clipboard_handler(handler));

            let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
            let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

            let config = SessionConfig {
                enable_clipboard: true,
                ..Default::default()
            };
            let (pipeline, mut state_rx, _video_rx, _input_tx) =
                ClientSessionPipeline::spawn_with_channel_manager(
                    config,
                    host_to_client_rx,
                    client_to_host_tx,
                    manager,
                );

            let hello = with_timeout("ClientHello", client_to_host_rx.recv())
                .await
                .unwrap();
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));

            // Mutate clipboard before AuthResponse: monitor must not emit before Active,
            // and premature inbound channel messages before Active must be ignored.
            handle.set_text("before-active");
            host_to_client_tx
                .send(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                    ClipboardPayload::Text(String::from("premature-from-host")),
                )))
                .await
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(80), client_to_host_rx.recv())
                    .await
                    .is_err(),
                "clipboard monitor must not emit before SessionState::Active"
            );

            // Transition to Active.
            host_to_client_tx
                .send(WireMessage::Handshake(HandshakeMessage::AuthResponse {
                    success: true,
                    session_token: Some(String::from("tok-clip-01")),
                    error_message: None,
                }))
                .await
                .unwrap();
            with_timeout("SessionState::Active", async {
                while *state_rx.borrow_and_update() != SessionState::Active {
                    state_rx.changed().await.unwrap();
                }
            })
            .await;

            // Premature inbound clipboard message sent before AuthResponse was ignored.
            assert_eq!(handle.get_text(), Some(String::from("before-active")));
            assert_eq!(pipeline.channel_messages_routed(), 0);

            // Pre-existing local clipboard content was seeded before Active and must NOT be emitted.
            assert!(
                tokio::time::timeout(Duration::from_millis(80), client_to_host_rx.recv())
                    .await
                    .is_err(),
                "pre-existing local clipboard must be seeded and not emitted upon SessionState::Active"
            );

            // Subsequent local text update emits WireMessage::Channel(Clipboard(Text(...))).
            handle.set_text("from-client");
            let local_clip = with_timeout("updated local clipboard", client_to_host_rx.recv())
                .await
                .unwrap();
            assert_eq!(
                local_clip,
                WireMessage::Channel(VirtualChannelMessage::Clipboard(ClipboardPayload::Text(
                    String::from("from-client")
                )))
            );

            // Inbound clipboard payload routes to backend, increments counter, and does not echo.
            host_to_client_tx
                .send(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                    ClipboardPayload::Text(String::from("from-host")),
                )))
                .await
                .unwrap();

            with_timeout("inbound clipboard routed", async {
                while pipeline.channel_messages_routed() < 1 {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            assert_eq!(handle.get_text(), Some(String::from("from-host")));
            assert_eq!(pipeline.channel_messages_routed(), 1);
            assert!(
                tokio::time::timeout(Duration::from_millis(80), client_to_host_rx.recv())
                    .await
                    .is_err(),
                "inbound clipboard update must not echo back to host"
            );

            // Terminating the session drains all pipeline tasks (including clipboard monitor).
            let _ = pipeline.state.send(SessionState::Terminated {
                reason: String::from("test complete"),
            });
            tokio::time::timeout(Duration::from_secs(1), async {
                while !pipeline.tasks_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("all pipeline tasks should finish within 1s after Terminated");
            assert!(pipeline.tasks_finished());
        }

        // 2. Disabled path: inbound clipboard ignored and local updates emit nothing.
        {
            let handle = MemoryClipboardHandle::new();
            let handler = ClipboardChannelHandler::with_backend(Box::new(handle.backend()))
                .with_poll_interval(Duration::from_millis(20));
            let manager = Arc::new(VirtualChannelManager::with_clipboard_handler(handler));

            let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
            let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

            let config = SessionConfig {
                enable_clipboard: false,
                ..Default::default()
            };
            let (pipeline, mut state_rx, _video_rx, _input_tx) =
                ClientSessionPipeline::spawn_with_channel_manager(
                    config,
                    host_to_client_rx,
                    client_to_host_tx,
                    manager,
                );

            let hello = with_timeout("ClientHello (disabled)", client_to_host_rx.recv())
                .await
                .unwrap();
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));

            host_to_client_tx
                .send(WireMessage::Handshake(HandshakeMessage::AuthResponse {
                    success: true,
                    session_token: Some(String::from("tok-clip-disabled")),
                    error_message: None,
                }))
                .await
                .unwrap();
            with_timeout("SessionState::Active (disabled)", async {
                while *state_rx.borrow_and_update() != SessionState::Active {
                    state_rx.changed().await.unwrap();
                }
            })
            .await;

            // Inbound clipboard must be ignored when enable_clipboard == false.
            host_to_client_tx
                .send(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                    ClipboardPayload::Text(String::from("ignored-from-host")),
                )))
                .await
                .unwrap();
            // Send a BandwidthEstimate after the clipboard message and wait for it to be processed
            // so we know demux_loop has already seen the clipboard message.
            host_to_client_tx
                .send(WireMessage::Control(ControlMessage::BandwidthEstimate {
                    bytes_per_sec: 1_000_000,
                    rtt_ms: 9.5,
                    jitter_ms: 0.2,
                }))
                .await
                .unwrap();
            with_timeout("BandwidthEstimate processed", async {
                loop {
                    if (pipeline.metrics.lock().await.rtt_ms - 9.5).abs() < f32::EPSILON {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await;

            assert_eq!(handle.get_text(), None);
            assert_eq!(pipeline.channel_messages_routed(), 0);

            // Local clipboard changes must emit zero wire messages when disabled.
            handle.set_text("local-while-disabled");
            assert!(
                tokio::time::timeout(Duration::from_millis(80), client_to_host_rx.recv())
                    .await
                    .is_err(),
                "local clipboard updates must emit zero wire messages when enable_clipboard is false"
            );

            let _ = pipeline.state.send(SessionState::Terminated {
                reason: String::from("test complete"),
            });
            tokio::time::timeout(Duration::from_secs(1), async {
                while !pipeline.tasks_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("pipeline tasks should finish within 1s after Terminated");
        }
    }

    struct SlowClipboardBackend {
        delay: Duration,
        text: Arc<std::sync::Mutex<Option<String>>>,
    }

    impl ClipboardBackend for SlowClipboardBackend {
        fn get_text(&mut self) -> Result<Option<String>> {
            Ok(self.text.lock().unwrap_or_else(|e| e.into_inner()).clone())
        }

        fn set_text(&mut self, text: String) -> Result<()> {
            std::thread::sleep(self.delay);
            *self.text.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
            Ok(())
        }

        fn get_image(&mut self) -> Result<Option<ClipboardImage>> {
            Ok(None)
        }

        fn set_image(&mut self, _image: ClipboardImage) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_demux_loop_not_stalled_by_slow_clipboard_backend() {
        let stored_text = Arc::new(std::sync::Mutex::new(None));
        let backend = SlowClipboardBackend {
            delay: Duration::from_millis(250),
            text: stored_text.clone(),
        };
        let handler = ClipboardChannelHandler::with_backend(Box::new(backend))
            .with_poll_interval(Duration::from_secs(1));
        let manager = Arc::new(VirtualChannelManager::with_clipboard_handler(handler));

        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(32);

        let config = SessionConfig {
            enable_clipboard: true,
            ..Default::default()
        };
        let (pipeline, mut state_rx, mut video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                config,
                host_to_client_rx,
                client_to_host_tx,
                manager,
            );

        let hello = with_timeout("ClientHello", client_to_host_rx.recv())
            .await
            .unwrap();
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        host_to_client_tx
            .send(WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                session_token: Some(String::from("tok-slow-clip")),
                error_message: None,
            }))
            .await
            .unwrap();
        with_timeout("SessionState::Active", async {
            while *state_rx.borrow_and_update() != SessionState::Active {
                state_rx.changed().await.unwrap();
            }
        })
        .await;

        let start = Instant::now();

        // Send a slow inbound clipboard write immediately followed by a valid 4x4 RawBgra video frame.
        host_to_client_tx
            .send(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                ClipboardPayload::Text(String::from("slow-clip")),
            )))
            .await
            .unwrap();
        host_to_client_tx
            .send(WireMessage::Video(VideoFrameMessage {
                frame_id: 1,
                monitor_id: 0,
                timestamp_us: 1000,
                codec: VideoCodec::RawBgra,
                is_keyframe: true,
                width: 4,
                height: 4,
                stride: 16,
                format: PixelFormat::Bgra8,
                payload: vec![0xAA; 64],
            }))
            .await
            .unwrap();

        // Decoded video frame and FrameAck must arrive well before the 250ms clipboard write finishes.
        let (decoded, ack) = tokio::time::timeout(Duration::from_millis(150), async {
            let decoded = video_rx.recv().await.expect("video_rx closed unexpectedly");
            let ack = client_to_host_rx
                .recv()
                .await
                .expect("client_to_host_rx closed unexpectedly");
            (decoded, ack)
        })
        .await
        .expect("video frame and FrameAck must arrive within 150ms without stalling on slow clipboard write");

        assert!(
            start.elapsed() < Duration::from_millis(150),
            "demux_loop stalled on slow clipboard backend (elapsed {:?})",
            start.elapsed()
        );
        assert_eq!(decoded.frame_index, 1);
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 4);
        assert_eq!(decoded.format, PixelFormat::Bgra8);
        assert!(matches!(
            ack,
            WireMessage::Control(ControlMessage::FrameAck { frame_id: 1, .. })
        ));

        // After the slow clipboard write completes, channel_messages_routed reaches 1.
        with_timeout("slow clipboard routed", async {
            while pipeline.channel_messages_routed() < 1 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert_eq!(pipeline.channel_messages_routed(), 1);
        assert_eq!(
            *stored_text.lock().unwrap_or_else(|e| e.into_inner()),
            Some(String::from("slow-clip"))
        );

        let _ = pipeline.state.send(SessionState::Terminated {
            reason: String::from("test complete"),
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !pipeline.tasks_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pipeline tasks should finish within 1s after Terminated");
        assert!(pipeline.tasks_finished());
    }

    #[test]
    fn test_session_config_resolved_supported_codecs_prioritizes_preferred_without_duplicates() {
        let supported = ClientVideoDecoder::supported_codecs();
        let default_cfg = SessionConfig::default();
        let default_codecs = default_cfg.resolved_supported_codecs();
        assert!(
            default_codecs.contains(&VideoCodec::RawBgra),
            "RawBgra fallback must always be advertised"
        );
        assert!(
            default_codecs.iter().all(|codec| supported.contains(codec)),
            "resolved codecs must only contain platform-supported codecs"
        );

        // Preferred codec promotion works for every codec without duplicates, and filters
        // unavailable compressed codecs on platforms without a native decoder.
        for preferred in [VideoCodec::AV1, VideoCodec::H264, VideoCodec::RawBgra] {
            let cfg = SessionConfig {
                preferred_video_codec: preferred,
                ..SessionConfig::default()
            };
            let resolved = cfg.resolved_supported_codecs();
            assert!(
                resolved.contains(&VideoCodec::RawBgra),
                "RawBgra fallback must remain present for preferred {preferred:?}"
            );
            assert_eq!(resolved.len(), supported.len());
            for (idx, codec) in resolved.iter().enumerate() {
                assert!(
                    supported.contains(codec),
                    "resolved codec {codec:?} must be supported on this platform"
                );
                assert!(
                    !resolved[..idx].contains(codec),
                    "resolved codecs must not contain duplicates: {resolved:?}"
                );
            }
            if supported.contains(&preferred) {
                assert_eq!(resolved.first(), Some(&preferred));
            } else {
                assert!(!resolved.contains(&preferred));
            }
        }

        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                default_codecs,
                vec![VideoCodec::AV1, VideoCodec::H264, VideoCodec::RawBgra]
            );

            let h264_cfg = SessionConfig {
                preferred_video_codec: VideoCodec::H264,
                ..SessionConfig::default()
            };
            assert_eq!(
                h264_cfg.resolved_supported_codecs(),
                vec![VideoCodec::H264, VideoCodec::AV1, VideoCodec::RawBgra]
            );

            let raw_cfg = SessionConfig {
                preferred_video_codec: VideoCodec::RawBgra,
                ..SessionConfig::default()
            };
            assert_eq!(
                raw_cfg.resolved_supported_codecs(),
                vec![VideoCodec::RawBgra, VideoCodec::AV1, VideoCodec::H264]
            );
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            assert_eq!(default_codecs, vec![VideoCodec::RawBgra]);
            let h264_cfg = SessionConfig {
                preferred_video_codec: VideoCodec::H264,
                ..SessionConfig::default()
            };
            assert_eq!(
                h264_cfg.resolved_supported_codecs(),
                vec![VideoCodec::RawBgra]
            );
        }
    }

    #[tokio::test]
    async fn test_demux_topology_layout_added_and_removed_updates_watch() {
        let (host_to_client_tx, host_to_client_rx) = mpsc::channel(32);
        let (client_to_host_tx, _client_to_host_rx) = mpsc::channel(32);

        let (pipeline, _state_rx, _video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig {
                    enable_clipboard: false,
                    ..Default::default()
                },
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        let mut topology_rx = pipeline.subscribe_topology();
        assert!(pipeline.monitors().is_empty());
        assert!(topology_rx.borrow().is_empty());

        let m0 = MonitorInfo {
            monitor_id: 0,
            name: String::from("DP-1"),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_rate_hz: 60,
            is_primary: true,
        };
        let m1 = MonitorInfo {
            monitor_id: 1,
            name: String::from("HDMI-1"),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.25,
            refresh_rate_hz: 120,
            is_primary: false,
        };
        let m1_updated = MonitorInfo {
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
            ..m1.clone()
        };

        // 1. DisplayLayout initializes the authoritative monitor list.
        host_to_client_tx
            .send(WireMessage::Topology(TopologyMessage::DisplayLayout {
                monitors: vec![m0.clone()],
            }))
            .await
            .expect("send DisplayLayout");
        with_timeout("DisplayLayout watch update", topology_rx.changed())
            .await
            .expect("topology_rx should receive DisplayLayout update");
        assert_eq!(*topology_rx.borrow(), vec![m0.clone()]);
        assert_eq!(pipeline.monitors(), vec![m0.clone()]);

        // 2. DisplayAdded appends a new monitor.
        host_to_client_tx
            .send(WireMessage::Topology(TopologyMessage::DisplayAdded(
                m1.clone(),
            )))
            .await
            .expect("send DisplayAdded");
        with_timeout("DisplayAdded watch update", topology_rx.changed())
            .await
            .expect("topology_rx should receive DisplayAdded update");
        assert_eq!(*topology_rx.borrow(), vec![m0.clone(), m1.clone()]);
        assert_eq!(pipeline.monitors(), vec![m0.clone(), m1.clone()]);

        // 3. DisplayAdded with an existing monitor_id replaces that monitor in place.
        host_to_client_tx
            .send(WireMessage::Topology(TopologyMessage::DisplayAdded(
                m1_updated.clone(),
            )))
            .await
            .expect("send DisplayAdded replacement");
        with_timeout("DisplayAdded replace watch update", topology_rx.changed())
            .await
            .expect("topology_rx should receive DisplayAdded replacement update");
        assert_eq!(*topology_rx.borrow(), vec![m0.clone(), m1_updated.clone()]);
        assert_eq!(pipeline.monitors(), vec![m0.clone(), m1_updated.clone()]);

        // 4. Inbound ResizeRequest is ignored and does not mutate topology or emit an update;
        //    subsequent DisplayRemoved removes monitor 0 cleanly.
        let mut scratch = vec![m0.clone(), m1_updated.clone()];
        assert!(
            !apply_topology_message(
                &mut scratch,
                &TopologyMessage::ResizeRequest {
                    monitor_id: 0,
                    width: 1280,
                    height: 720,
                    scale_factor: 1.5,
                },
            ),
            "inbound ResizeRequest must be ignored by apply_topology_message"
        );
        assert_eq!(scratch, vec![m0.clone(), m1_updated.clone()]);

        host_to_client_tx
            .send(WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 0,
                width: 1280,
                height: 720,
                scale_factor: 1.5,
            }))
            .await
            .expect("send inbound ResizeRequest");
        host_to_client_tx
            .send(WireMessage::Topology(TopologyMessage::DisplayRemoved {
                monitor_id: 0,
            }))
            .await
            .expect("send DisplayRemoved");
        with_timeout("DisplayRemoved watch update", topology_rx.changed())
            .await
            .expect("topology_rx should receive DisplayRemoved update");
        assert_eq!(*topology_rx.borrow(), vec![m1_updated.clone()]);
        assert_eq!(pipeline.monitors(), vec![m1_updated]);

        let _ = pipeline.state.send(SessionState::Terminated {
            reason: String::from("test complete"),
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !pipeline.tasks_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pipeline tasks should finish within 1s after Terminated");
        assert!(pipeline.tasks_finished());
    }

    #[tokio::test]
    async fn test_pipeline_send_and_try_send_resize_request() {
        let (_host_to_client_tx, host_to_client_rx) = mpsc::channel(8);
        let (client_to_host_tx, mut client_to_host_rx) = mpsc::channel(8);

        let (pipeline, _state_rx, _video_rx, _input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                SessionConfig {
                    enable_clipboard: false,
                    ..Default::default()
                },
                host_to_client_rx,
                client_to_host_tx,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        // Drain initial ClientHello so the next messages are strictly our ResizeRequests.
        let hello = with_timeout("initial ClientHello", client_to_host_rx.recv())
            .await
            .expect("expected initial ClientHello");
        assert!(matches!(
            hello,
            WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
        ));

        pipeline
            .send_resize_request(0, 2560, 1440, 1.5)
            .await
            .expect("send_resize_request should succeed");
        let first = with_timeout("send_resize_request frame", client_to_host_rx.recv())
            .await
            .expect("expected ResizeRequest frame");
        assert_eq!(
            first,
            WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 0,
                width: 2560,
                height: 1440,
                scale_factor: 1.5,
            })
        );

        assert!(
            pipeline.try_send_resize_request(1, 1920, 1080, 2.0),
            "try_send_resize_request should return true when wire_tx has capacity"
        );
        let second = with_timeout("try_send_resize_request frame", client_to_host_rx.recv())
            .await
            .expect("expected second ResizeRequest frame");
        assert_eq!(
            second,
            WireMessage::Topology(TopologyMessage::ResizeRequest {
                monitor_id: 1,
                width: 1920,
                height: 1080,
                scale_factor: 2.0,
            })
        );

        let _ = pipeline.state.send(SessionState::Terminated {
            reason: String::from("test complete"),
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !pipeline.tasks_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pipeline tasks should finish within 1s after Terminated");
        assert!(pipeline.tasks_finished());
    }
}
