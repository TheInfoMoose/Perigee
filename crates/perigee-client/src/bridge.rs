//! QUIC Transport Session Bridge (`QuicSessionBridge`).
//!
//! Connects [`ClientSessionPipeline`] `mpsc` channels directly to [`perigee_net::QuicConnectionManager`],
//! routing ultra-low-latency `WireMessage::Input` and `ControlMessage::FrameAck` packets over
//! unordered QUIC UDP datagrams (`send_datagram` / `recv_datagram`) and length-prefixed
//! `Handshake`, `Topology`, `Video`, `Audio`, `Channel`, and reliable `Control` messages
//! (such as `LossReport`) over QUIC unidirectional streams (`send_uni_message` / `recv_uni_message`).
//!
//! Session lifecycle progresses through `Connecting` → `Authenticating` → `Active` → `Terminated`.
//! [`QuicSessionBridge::disconnect`] (or [`crate::connect::ClientSession::disconnect`]) is the only
//! teardown path.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use perigee_net::QuicConnectionManager;
use perigee_protocol::{ControlMessage, InputEvent, WireMessage};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::render::DecodedFrameSurface;
use crate::session::{ClientSessionPipeline, SessionConfig, SessionState, VirtualChannelManager};

/// Default channel depth for inbound/outbound wire messages bridged between
/// [`ClientSessionPipeline`] and [`QuicConnectionManager`].
pub const BRIDGE_WIRE_CHANNEL_CAPACITY: usize = 256;

/// Transport bridge coupling a [`ClientSessionPipeline`] to an active [`QuicConnectionManager`].
pub struct QuicSessionBridge {
    pub pipeline: ClientSessionPipeline,
    pub connection: Arc<QuicConnectionManager>,
    pub is_running: Arc<AtomicBool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    drained: AtomicBool,
    disconnect_lock: tokio::sync::Mutex<()>,
}

impl QuicSessionBridge {
    /// Returns `true` if `msg` must be transmitted as an unframed QUIC UDP datagram
    /// (`WireMessage::Input` and `ControlMessage::FrameAck`), or `false` if it must be
    /// length-prefixed over a QUIC stream.
    pub const fn is_datagram_message(msg: &WireMessage) -> bool {
        matches!(
            msg,
            WireMessage::Input(_) | WireMessage::Control(ControlMessage::FrameAck { .. })
        )
    }

    /// Dispatches a single outbound [`WireMessage`] over `connection`, routing datagram-eligible
    /// messages via [`QuicConnectionManager::send_datagram`], `WireMessage::Channel` payloads over
    /// bidirectional QUIC streams (`open_bidirectional_stream`), and all other stream-framed
    /// messages via [`QuicConnectionManager::send_uni_message`].
    pub async fn dispatch_outbound(
        connection: &QuicConnectionManager,
        msg: &WireMessage,
    ) -> Result<()> {
        if Self::is_datagram_message(msg) {
            connection
                .send_datagram(msg)
                .context("Failed to transmit outbound QUIC datagram message")
        } else if matches!(msg, WireMessage::Channel(_)) {
            let framed = match perigee_protocol::encode_length_prefixed(msg) {
                Ok(framed) => framed,
                Err(err) => {
                    warn!(
                        error = %err,
                        "Dropping unencodable outbound virtual channel message"
                    );
                    return Ok(());
                }
            };
            let (mut send_stream, _recv_stream) = connection
                .open_bidirectional_stream()
                .await
                .context("Failed to open QUIC bidirectional stream for virtual channel message")?;
            send_stream
                .write_all(&framed)
                .await
                .context("Failed to write outbound virtual channel message to bi-stream")?;
            send_stream
                .finish()
                .context("Failed to finish outbound virtual channel bi-stream")?;
            connection
                .metrics
                .bytes_sent
                .fetch_add(framed.len() as u64, Ordering::Relaxed);
            Ok(())
        } else {
            connection
                .send_uni_message(msg)
                .await
                .context("Failed to transmit outbound QUIC unidirectional stream message")
        }
    }

    /// Spawns a [`ClientSessionPipeline`] and binds its inbound/outbound wire channels to
    /// the provided [`QuicConnectionManager`].
    pub fn spawn(
        config: SessionConfig,
        connection: Arc<QuicConnectionManager>,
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
        Self::spawn_with_channel_manager(config, connection, channel_manager)
    }

    /// Spawns a [`ClientSessionPipeline`] with the supplied [`VirtualChannelManager`] and binds
    /// its inbound/outbound wire channels to the provided [`QuicConnectionManager`].
    pub fn spawn_with_channel_manager(
        config: SessionConfig,
        connection: Arc<QuicConnectionManager>,
        channel_manager: Arc<VirtualChannelManager>,
    ) -> (
        Self,
        watch::Receiver<SessionState>,
        mpsc::Receiver<DecodedFrameSurface>,
        mpsc::Sender<InputEvent>,
    ) {
        let (inbound_tx, inbound_rx) = mpsc::channel(BRIDGE_WIRE_CHANNEL_CAPACITY);
        let (outbound_tx, mut outbound_rx) = mpsc::channel(BRIDGE_WIRE_CHANNEL_CAPACITY);

        let (pipeline, state_rx, video_rx, input_tx) =
            ClientSessionPipeline::spawn_with_channel_manager(
                config,
                inbound_rx,
                outbound_tx,
                channel_manager,
            );

        let is_running = Arc::new(AtomicBool::new(true));

        // Task 1: Outbound pump (ClientSessionPipeline -> QuicConnectionManager)
        let conn_outbound = connection.clone();
        let running_outbound = is_running.clone();
        let outbound_handle = tokio::spawn(async move {
            while running_outbound.load(Ordering::Relaxed) {
                let msg = tokio::select! {
                    _ = conn_outbound.connection.closed() => break,
                    maybe_msg = outbound_rx.recv() => {
                        let Some(msg) = maybe_msg else {
                            break;
                        };
                        msg
                    }
                };
                if let Err(e) = Self::dispatch_outbound(&conn_outbound, &msg).await {
                    debug!(error = %e, "Outbound QUIC bridge dispatch terminated");
                    break;
                }
            }
            running_outbound.store(false, Ordering::Relaxed);
        });

        // Task 2: Inbound QUIC datagram receiver loop (QuicConnectionManager -> ClientSessionPipeline)
        let conn_dgram = connection.clone();
        let inbound_tx_dgram = inbound_tx.clone();
        let running_dgram = is_running.clone();
        let dgram_handle = tokio::spawn(async move {
            while running_dgram.load(Ordering::Relaxed) {
                match conn_dgram.recv_datagram().await {
                    Ok(msg) => {
                        if inbound_tx_dgram.send(msg).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        debug!(error = %e, "Inbound QUIC datagram loop ended");
                        break;
                    }
                }
            }
        });

        // Task 3: Inbound QUIC unidirectional stream receiver loop (QuicConnectionManager -> ClientSessionPipeline)
        let conn_uni = connection.clone();
        let inbound_tx_uni = inbound_tx.clone();
        let running_uni = is_running.clone();
        let uni_handle = tokio::spawn(async move {
            while running_uni.load(Ordering::Relaxed) {
                match conn_uni.recv_uni_message().await {
                    Ok(msg) => {
                        if inbound_tx_uni.send(msg).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        if running_uni.load(Ordering::Relaxed) {
                            warn!(error = %e, "Inbound QUIC unidirectional stream loop ended");
                        }
                        break;
                    }
                }
            }
        });

        // Task 4: Close watcher (marks session Terminated if the QUIC connection closes)
        let conn_close = connection.clone();
        let running_close = is_running.clone();
        let state_close = pipeline.state.clone();
        let close_handle = tokio::spawn(async move {
            let err = conn_close.connection.closed().await;
            running_close.store(false, Ordering::SeqCst);
            state_close.send_if_modified(|state| {
                if matches!(state, SessionState::Terminated { .. }) {
                    false
                } else {
                    *state = SessionState::Terminated {
                        reason: format!("connection closed: {err}"),
                    };
                    true
                }
            });
        });

        // Task 5: Inbound QUIC bidirectional stream receiver loop (QuicConnectionManager -> ClientSessionPipeline)
        let conn_bi = connection.clone();
        let inbound_tx_bi = inbound_tx;
        let running_bi = is_running.clone();
        let bi_handle = tokio::spawn(async move {
            while running_bi.load(Ordering::Relaxed) {
                let accept_res = tokio::select! {
                    _ = conn_bi.connection.closed() => break,
                    res = conn_bi.connection.accept_bi() => res,
                };
                let (mut send_stream, mut recv_stream) = match accept_res {
                    Ok(streams) => streams,
                    Err(e) => {
                        if running_bi.load(Ordering::Relaxed) {
                            debug!(error = %e, "Inbound QUIC bidirectional stream loop ended");
                        }
                        break;
                    }
                };
                let data = match recv_stream
                    .read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4)
                    .await
                {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        debug!(error = %e, "Failed to read inbound QUIC bidirectional stream");
                        continue;
                    }
                };
                conn_bi
                    .metrics
                    .bytes_received
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
                match perigee_protocol::decode_length_prefixed(&data) {
                    Ok(msg) => {
                        if inbound_tx_bi.send(msg).await.is_err() {
                            break;
                        }
                        let _ = send_stream.finish();
                    }
                    Err(e) => {
                        warn!(error = %e, "Failed to decode inbound QUIC bidirectional stream message");
                    }
                }
            }
        });

        let bridge = Self {
            pipeline,
            connection,
            is_running,
            tasks: Mutex::new(vec![
                outbound_handle,
                dgram_handle,
                uni_handle,
                close_handle,
                bi_handle,
            ]),
            drained: AtomicBool::new(false),
            disconnect_lock: tokio::sync::Mutex::new(()),
        };

        (bridge, state_rx, video_rx, input_tx)
    }

    /// Returns the peer's TLS 1.3 leaf certificate SHA-256 digest captured during the QUIC handshake.
    pub fn peer_cert_sha256(&self) -> Option<[u8; 32]> {
        self.connection.peer_cert_sha256()
    }

    /// Returns `true` if the bridge pump tasks are active.
    pub fn is_active(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Signals all bridge pump tasks to stop.
    pub fn stop(&self) {
        self.is_running.store(false, Ordering::SeqCst);
    }

    /// Returns `true` when all bridge and pipeline tasks have finished or been drained by [`Self::disconnect`].
    pub fn tasks_finished(&self) -> bool {
        if self.drained.load(Ordering::SeqCst) {
            return true;
        }
        let guard = match self.tasks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        !guard.is_empty()
            && guard.iter().all(JoinHandle::is_finished)
            && self.pipeline.tasks_finished()
    }

    /// Cleanly disconnects the session: notifies the host, stops pump tasks, closes the QUIC
    /// connection, transitions the session state to `Terminated`, and drains all spawned tasks.
    pub async fn disconnect(&self, reason: &str) {
        let _disconnect_guard = self.disconnect_lock.lock().await;

        let already_terminated = matches!(
            *self.pipeline.state.borrow(),
            SessionState::Terminated { .. }
        );
        if !already_terminated {
            let msg = WireMessage::Control(ControlMessage::Disconnect {
                reason: reason.to_string(),
            });
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                self.connection.send_uni_message_acked(&msg),
            )
            .await;
        }

        self.stop();
        self.connection
            .connection
            .close(0u32.into(), b"client disconnect");

        self.pipeline.state.send_if_modified(|state| {
            if matches!(state, SessionState::Terminated { .. }) {
                false
            } else {
                *state = SessionState::Terminated {
                    reason: format!("client disconnect: {reason}"),
                };
                true
            }
        });

        let mut handles = {
            let mut guard = match self.tasks.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            std::mem::take(&mut *guard)
        };
        handles.extend(self.pipeline.take_tasks());

        if !handles.is_empty() {
            let abort_handles: Vec<_> = handles.iter().map(JoinHandle::abort_handle).collect();
            let join_all = async move {
                for handle in handles {
                    let _ = handle.await;
                }
            };
            if tokio::time::timeout(Duration::from_secs(2), join_all)
                .await
                .is_err()
            {
                for abort_handle in abort_handles {
                    abort_handle.abort();
                }
            }
        }

        self.drained.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::{ConnectOptions, connect_with_channel_manager};
    use perigee_net::{
        LoopbackPeers, QuicClientTransport, QuicServerListener, QuicTransportConfig,
    };
    use perigee_protocol::{
        AudioCodec, AudioDirection, AudioFrameMessage, ClipboardPayload, ElementState,
        HandshakeMessage, MouseButtonCode, PixelFormat, VideoCodec, VideoFrameMessage,
        VirtualChannelMessage,
    };

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);
    const DATAGRAM_RETRY_INTERVAL: Duration = Duration::from_millis(50);

    async fn with_timeout<F, T>(label: &str, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        tokio::time::timeout(TEST_TIMEOUT, fut)
            .await
            .unwrap_or_else(|_| panic!("timed out after {TEST_TIMEOUT:?} waiting for {label}"))
    }

    #[test]
    fn test_datagram_vs_stream_message_classification() {
        let input_msg = WireMessage::Input(InputEvent::MouseMove {
            monitor_id: 1,
            x: 100.0,
            y: 200.0,
            is_absolute: true,
        });
        assert!(QuicSessionBridge::is_datagram_message(&input_msg));

        let ack_msg = WireMessage::Control(ControlMessage::FrameAck {
            frame_id: 7,
            monitor_id: 1,
            render_delay_us: 320,
        });
        assert!(QuicSessionBridge::is_datagram_message(&ack_msg));

        let loss_msg = WireMessage::Control(ControlMessage::LossReport {
            missing_frames: vec![5, 6],
        });
        assert!(!QuicSessionBridge::is_datagram_message(&loss_msg));

        let hello_msg = WireMessage::Handshake(HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: String::from("c1"),
            client_name: String::from("test"),
            supported_codecs: vec![VideoCodec::AV1],
        });
        assert!(!QuicSessionBridge::is_datagram_message(&hello_msg));

        let audio_msg = WireMessage::Audio(AudioFrameMessage {
            stream_id: 1,
            timestamp_us: 20_000,
            direction: AudioDirection::HostToClientSpeaker,
            codec: AudioCodec::Opus,
            channels: 2,
            sample_rate: 48_000,
            payload: vec![0x11; 192],
        });
        assert!(!QuicSessionBridge::is_datagram_message(&audio_msg));
    }

    #[tokio::test]
    async fn test_quic_session_bridge_end_to_end_loopback() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC server listener");
        let server_addr = listener.local_addr().unwrap();

        let (input_ack_tx, mut input_ack_rx) = tokio::sync::oneshot::channel();
        let server_handle = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");

            // 1. Receive ClientHello on unidirectional stream
            let hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Server failed to receive ClientHello");
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));

            // 2. Send AuthResponse { success: true } over unidirectional stream
            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("bridge-tok-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Server failed to send AuthResponse");

            // 3. Send VideoFrame #1 over unidirectional stream and expect FrameAck over datagram
            with_timeout(
                "server send VideoFrame #1",
                server_conn.send_uni_message(&WireMessage::Video(VideoFrameMessage {
                    frame_id: 1,
                    monitor_id: 1,
                    timestamp_us: 16_666,
                    codec: VideoCodec::RawBgra,
                    is_keyframe: true,
                    width: 1280,
                    height: 720,
                    stride: 1280 * 4,
                    format: PixelFormat::Bgra8,
                    payload: vec![0xAA; 256],
                })),
            )
            .await
            .expect("Server failed to send VideoFrame #1");

            let ack_dgram = with_timeout("server recv FrameAck #1", server_conn.recv_datagram())
                .await
                .expect("Server failed to receive FrameAck datagram");
            assert!(matches!(
                ack_dgram,
                WireMessage::Control(ControlMessage::FrameAck { frame_id: 1, .. })
            ));

            // 4. Send VideoFrame #3 (skipping #2) to trigger LossReport on unidirectional stream
            with_timeout(
                "server send VideoFrame #3",
                server_conn.send_uni_message(&WireMessage::Video(VideoFrameMessage {
                    frame_id: 3,
                    monitor_id: 1,
                    timestamp_us: 49_998,
                    codec: VideoCodec::RawBgra,
                    is_keyframe: false,
                    width: 1280,
                    height: 720,
                    stride: 1280 * 4,
                    format: PixelFormat::Bgra8,
                    payload: vec![0xBB; 256],
                })),
            )
            .await
            .expect("Server failed to send VideoFrame #3");

            let loss_uni = with_timeout("server recv LossReport", server_conn.recv_uni_message())
                .await
                .expect("Server failed to receive LossReport over uni stream");
            assert_eq!(
                loss_uni,
                WireMessage::Control(ControlMessage::LossReport {
                    missing_frames: vec![2],
                })
            );

            // Drain FrameAck #3 datagram
            let ack_3 = with_timeout("server recv FrameAck #3", server_conn.recv_datagram())
                .await
                .expect("Server failed to receive FrameAck #3 datagram");
            assert!(matches!(
                ack_3,
                WireMessage::Control(ControlMessage::FrameAck { frame_id: 3, .. })
            ));

            // 5. Send speaker AudioFrameMessage over unidirectional stream
            with_timeout(
                "server send AudioFrameMessage",
                server_conn.send_uni_message(&WireMessage::Audio(AudioFrameMessage {
                    stream_id: 9,
                    timestamp_us: 20_000,
                    direction: AudioDirection::HostToClientSpeaker,
                    codec: AudioCodec::Opus,
                    channels: 2,
                    sample_rate: 48_000,
                    payload: vec![0x7F; 192],
                })),
            )
            .await
            .expect("Server failed to send AudioFrameMessage");

            // 6. Receive client mouse input over QUIC datagram
            let input_dgram = with_timeout("server recv InputEvent", server_conn.recv_datagram())
                .await
                .expect("Server failed to receive InputEvent datagram");
            let _ = input_ack_tx.send(());

            (listener, server_conn, input_dgram)
        });

        let client_transport = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = Arc::new(
            with_timeout(
                "client connect_mtls",
                client_transport.connect_mtls(server_addr, peers.client_auth()),
            )
            .await
            .expect("Client failed to connect to QUIC listener"),
        );

        let (bridge, mut state_rx, mut video_rx, _input_tx) =
            QuicSessionBridge::spawn_with_channel_manager(
                SessionConfig::default(),
                client_conn,
                Arc::new(VirtualChannelManager::new_in_memory()),
            );

        assert!(bridge.is_active());
        assert!(bridge.peer_cert_sha256().is_some());

        // Wait for session state to transition to Active upon AuthResponse
        with_timeout("session state Active", async {
            while *state_rx.borrow_and_update() != SessionState::Active {
                state_rx.changed().await.unwrap();
            }
        })
        .await;
        assert_eq!(*state_rx.borrow(), SessionState::Active);

        // Receive both decoded video frames (#1 and #3)
        let f1 = with_timeout("video frame #1", video_rx.recv())
            .await
            .unwrap();
        assert_eq!(f1.frame_index, 1);
        let f3 = with_timeout("video frame #3", video_rx.recv())
            .await
            .unwrap();
        assert_eq!(f3.frame_index, 3);

        // Send a mouse button input event from the client pipeline (routed via QUIC datagram),
        // retrying periodically until the server confirms receipt so a dropped loopback UDP
        // packet cannot stall the test.
        with_timeout("deliver mouse button datagram", async {
            let mut interval = tokio::time::interval(DATAGRAM_RETRY_INTERVAL);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut input_ack_rx => break,
                    _ = interval.tick() => {
                        bridge
                            .pipeline
                            .send_mouse_button(
                                MouseButtonCode::Left,
                                ElementState::Pressed,
                                640.0,
                                360.0,
                            )
                            .await;
                    }
                }
            }
        })
        .await;

        let (_listener, _server_conn, received_input) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(
            received_input,
            WireMessage::Input(InputEvent::MouseButton {
                button: MouseButtonCode::Left,
                state: ElementState::Pressed,
                x: 640.0,
                y: 360.0,
            })
        );

        // Poll briefly for the asynchronous audio frame to be pushed into `pipeline.audio_buffer`
        for _ in 0..20 {
            if !bridge.pipeline.audio_buffer.lock().await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        let mut audio_buf = bridge.pipeline.audio_buffer.lock().await;
        assert_eq!(audio_buf.len(), 1);
        let popped_audio = audio_buf.pop_frame().unwrap();
        assert_eq!(popped_audio.stream_id, 9);
        assert_eq!(popped_audio.payload.len(), 192);
        drop(audio_buf);

        bridge.stop();
        assert!(!bridge.is_active());
    }

    #[tokio::test]
    async fn test_disconnect_sends_disconnect_and_drains_tasks() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to receive ClientHello");
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));

            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-disconnect-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse");

            let disconnect_msg =
                with_timeout("server recv Disconnect", server_conn.recv_uni_message())
                    .await
                    .expect("Failed to receive Disconnect message");

            with_timeout("server connection close", server_conn.connection.closed()).await;

            (listener, server_conn, disconnect_msg)
        });

        let session = with_timeout(
            "client connect",
            connect_with_channel_manager(
                ConnectOptions::new(server_addr.to_string(), peers.client_auth()),
                Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("connect should succeed");

        with_timeout("client disconnect", session.disconnect("test")).await;

        let (_listener, _server_conn, disconnect_msg) =
            with_timeout("server task", server_task).await.unwrap();
        assert_eq!(
            disconnect_msg,
            WireMessage::Control(ControlMessage::Disconnect {
                reason: String::from("test"),
            })
        );
        assert!(session.bridge.tasks_finished());
        assert!(!session.bridge.is_active());
        match session.state() {
            SessionState::Terminated { reason } => {
                assert!(
                    reason.starts_with("client disconnect"),
                    "expected reason to start with 'client disconnect', got: {reason}"
                );
            }
            other => panic!("expected Terminated, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_host_close_moves_client_to_terminated() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let _hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to receive ClientHello");

            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-host-close-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse");

            let _ = with_timeout("connected signal", connected_rx).await;
            server_conn.connection.close(0u32.into(), b"bye");
            (listener, server_conn)
        });

        let mut session = with_timeout(
            "client connect",
            connect_with_channel_manager(
                ConnectOptions::new(server_addr.to_string(), peers.client_auth()),
                Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("connect should succeed");
        let _ = connected_tx.send(());

        let terminated_reason = with_timeout("client state Terminated", async {
            loop {
                if let SessionState::Terminated { reason } =
                    session.state_rx.borrow_and_update().clone()
                {
                    return reason;
                }
                session.state_rx.changed().await.unwrap();
            }
        })
        .await;

        assert!(
            terminated_reason.starts_with("connection closed"),
            "expected reason to start with 'connection closed', got: {terminated_reason}"
        );
        assert!(!session.bridge.is_active());

        tokio::time::timeout(Duration::from_secs(2), async {
            while !session.bridge.tasks_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("All bridge and pipeline tasks should finish after host close");
        assert!(session.bridge.tasks_finished());

        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_disconnect_twice_is_harmless() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let _hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to receive ClientHello");

            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-twice-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse");

            let _ = with_timeout("server connection close", server_conn.connection.closed()).await;
            (listener, server_conn)
        });

        let session = with_timeout(
            "client connect",
            connect_with_channel_manager(
                ConnectOptions::new(server_addr.to_string(), peers.client_auth()),
                Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("connect should succeed");

        with_timeout("first disconnect", session.disconnect("first")).await;
        with_timeout("second disconnect", session.disconnect("second")).await;
        with_timeout("concurrent disconnects", async {
            tokio::join!(
                session.disconnect("concurrent-1"),
                session.disconnect("concurrent-2")
            );
        })
        .await;

        assert!(session.bridge.tasks_finished());
        assert!(!session.bridge.is_active());

        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_dispatch_outbound_routes_channel_messages_over_bi_stream() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC server listener");
        let server_addr = listener.local_addr().unwrap();

        let expected = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text(String::from("bi-outbound")),
        ));

        let server_handle = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let (_send, mut recv) =
                tokio::time::timeout(Duration::from_secs(2), server_conn.connection.accept_bi())
                    .await
                    .expect("timed out waiting for server accept_bi")
                    .expect("server accept_bi failed");
            let data = tokio::time::timeout(
                Duration::from_secs(2),
                recv.read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4),
            )
            .await
            .expect("timed out reading bi-stream payload")
            .expect("failed to read bi-stream payload");
            let decoded = perigee_protocol::decode_length_prefixed(&data)
                .expect("failed to decode length-prefixed channel message");
            (listener, server_conn, decoded)
        });

        let client_transport = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client_transport.connect_mtls(server_addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect to QUIC listener");

        let bytes_before = client_conn.metrics.bytes_sent.load(Ordering::Relaxed);
        with_timeout(
            "dispatch_outbound channel message",
            QuicSessionBridge::dispatch_outbound(&client_conn, &expected),
        )
        .await
        .expect("dispatch_outbound should send WireMessage::Channel over bi-stream");
        let bytes_after = client_conn.metrics.bytes_sent.load(Ordering::Relaxed);
        assert!(
            bytes_after > bytes_before,
            "expected bytes_sent to increase (before={bytes_before}, after={bytes_after})"
        );

        let (_listener, _server_conn, received) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(received, expected);
    }

    #[tokio::test]
    async fn test_bridge_dispatch_outbound_oversized_channel_is_non_fatal() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC server listener");
        let server_addr = listener.local_addr().unwrap();

        let oversized = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text("x".repeat(perigee_protocol::MAX_WIRE_FRAME_BYTES + 1)),
        ));
        let expected = WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text(String::from("valid-after-oversized")),
        ));

        let server_handle = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let (_send, mut recv) =
                tokio::time::timeout(Duration::from_secs(2), server_conn.connection.accept_bi())
                    .await
                    .expect("timed out waiting for server accept_bi")
                    .expect("server accept_bi failed");
            let data = tokio::time::timeout(
                Duration::from_secs(2),
                recv.read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4),
            )
            .await
            .expect("timed out reading bi-stream payload")
            .expect("failed to read bi-stream payload");
            let decoded = perigee_protocol::decode_length_prefixed(&data)
                .expect("failed to decode length-prefixed channel message");
            (listener, server_conn, decoded)
        });

        let client_transport = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client_transport.connect_mtls(server_addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect to QUIC listener");

        let bytes_before = client_conn.metrics.bytes_sent.load(Ordering::Relaxed);
        with_timeout(
            "dispatch_outbound oversized channel message",
            QuicSessionBridge::dispatch_outbound(&client_conn, &oversized),
        )
        .await
        .expect("oversized WireMessage::Channel must be dropped non-fatally");
        assert_eq!(
            client_conn.metrics.bytes_sent.load(Ordering::Relaxed),
            bytes_before,
            "dropped oversized channel message must not transmit bytes"
        );

        with_timeout(
            "dispatch_outbound valid channel message",
            QuicSessionBridge::dispatch_outbound(&client_conn, &expected),
        )
        .await
        .expect("connection must remain healthy for subsequent valid WireMessage::Channel");
        assert!(
            client_conn.metrics.bytes_sent.load(Ordering::Relaxed) > bytes_before,
            "subsequent valid channel message should transmit bytes"
        );

        let (_listener, _server_conn, received) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(received, expected);
    }
}
