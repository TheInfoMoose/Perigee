//! QUIC Connection Manager for Multiplexed Streams, Datagrams & RTT Monitoring
//!
//! Implements [`QuicConnectionManager`] wrapping an active `quinn::Connection` with
//! `postcard` datagram framing (`send_datagram` / `recv_datagram`), 4-byte little-endian
//! length-prefixed unidirectional stream framing (`send_uni_message` / `recv_uni_message`),
//! bidirectional stream allocation (`open_bidirectional_stream`), TLS 1.3 leaf certificate
//! SHA-256 channel binding accessor, and background RTT monitoring.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;

use perigee_protocol::{
    WireMessage, decode_length_prefixed, decode_wire_message, encode_length_prefixed,
    encode_wire_message,
};

use crate::{NODE_KEY_LEN, NetworkMetrics, QuicTransportConfig};

/// Primary Connection Controller for active QUIC Sessions (Client or Host)
pub struct QuicConnectionManager {
    pub connection: Connection,
    pub metrics: Arc<NetworkMetrics>,
    pub config: QuicTransportConfig,
    peer_cert_sha256: Option<[u8; 32]>,
    peer_node_key: Option<[u8; NODE_KEY_LEN]>,
}

impl QuicConnectionManager {
    pub fn new(
        connection: Connection,
        config: QuicTransportConfig,
        peer_cert_sha256: Option<[u8; 32]>,
    ) -> Self {
        Self {
            connection,
            metrics: Arc::new(NetworkMetrics::default()),
            config,
            peer_cert_sha256,
            peer_node_key: None,
        }
    }

    /// Records the peer's Ed25519 node key (set by the mutual-TLS endpoints).
    pub fn with_peer_node_key(mut self, peer_node_key: Option<[u8; NODE_KEY_LEN]>) -> Self {
        self.peer_node_key = peer_node_key;
        self
    }

    /// The peer's Ed25519 node key, when the connection was made with mutual TLS.
    pub fn peer_node_key(&self) -> Option<[u8; NODE_KEY_LEN]> {
        self.peer_node_key
    }

    /// Returns the SHA-256 fingerprint of the peer's TLS 1.3 leaf certificate for channel binding.
    pub fn peer_cert_sha256(&self) -> Option<[u8; 32]> {
        self.peer_cert_sha256
    }

    /// Sends an un-ordered, un-reliable UDP Datagram (ideal for ultra-low latency Mouse/Keyboard events)
    pub fn send_datagram(&self, msg: &WireMessage) -> Result<()> {
        let bytes =
            encode_wire_message(msg).context("Failed to serialize wire message for datagram")?;
        let byte_len = bytes.len() as u64;
        self.connection
            .send_datagram(bytes.into())
            .map_err(|e| anyhow!("Datagram transmission error: {e}"))?;

        self.metrics
            .bytes_sent
            .fetch_add(byte_len, Ordering::Relaxed);
        self.metrics.datagrams_sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Receives and decodes the next incoming QUIC datagram into a [`WireMessage`].
    pub async fn recv_datagram(&self) -> Result<WireMessage> {
        let data = self
            .connection
            .read_datagram()
            .await
            .context("Failed to read incoming QUIC datagram")?;
        self.metrics
            .bytes_received
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.metrics
            .datagrams_received
            .fetch_add(1, Ordering::Relaxed);
        decode_wire_message(&data).context("Failed to decode incoming QUIC datagram")
    }

    /// Opens a high-throughput uni-directional stream (ideal for Video/Audio frames)
    pub async fn open_unidirectional_stream(&self) -> Result<SendStream> {
        let send_stream = self
            .connection
            .open_uni()
            .await
            .context("Failed to open uni-directional QUIC stream")?;
        Ok(send_stream)
    }

    /// Sends a single length-prefixed [`WireMessage`] over a unidirectional stream.
    pub async fn send_uni_message(&self, msg: &WireMessage) -> Result<()> {
        let framed = encode_length_prefixed(msg)?;
        let mut stream = self.open_unidirectional_stream().await?;
        stream.write_all(&framed).await?;
        stream.finish()?;
        self.metrics
            .bytes_sent
            .fetch_add(framed.len() as u64, Ordering::Relaxed);
        Ok(())
    }

    /// Like [`Self::send_uni_message`], but returns only after the peer has acknowledged every
    /// byte of the stream (or stopped it), so closing the connection right after cannot discard
    /// the message.
    pub async fn send_uni_message_acked(&self, msg: &WireMessage) -> Result<()> {
        let framed = encode_length_prefixed(msg)?;
        let mut stream = self.open_unidirectional_stream().await?;
        stream.write_all(&framed).await?;
        stream.finish()?;
        self.metrics
            .bytes_sent
            .fetch_add(framed.len() as u64, Ordering::Relaxed);
        stream.stopped().await?;
        Ok(())
    }

    /// Accepts and decodes a single length-prefixed [`WireMessage`] from an incoming unidirectional stream.
    pub async fn recv_uni_message(&self) -> Result<WireMessage> {
        let mut recv = self.connection.accept_uni().await?;
        let data = recv
            .read_to_end(perigee_protocol::MAX_WIRE_FRAME_BYTES + 4)
            .await?;
        self.metrics
            .bytes_received
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(decode_length_prefixed(&data)?)
    }

    /// Opens a reliable bi-directional stream (ideal for Virtual Channels / ST v2 snapshot transfers)
    pub async fn open_bidirectional_stream(&self) -> Result<(SendStream, RecvStream)> {
        let (send_stream, recv_stream) = self
            .connection
            .open_bi()
            .await
            .context("Failed to open bi-directional QUIC stream")?;
        Ok((send_stream, recv_stream))
    }

    /// Background task monitoring Round-Trip Time (RTT) and connection state
    pub async fn start_metrics_monitor(&self, update_tx: mpsc::Sender<u32>) -> Result<()> {
        let connection = self.connection.clone();
        let metrics = self.metrics.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            loop {
                interval.tick().await;

                let rtt = connection.rtt().as_millis() as u64;
                metrics.rtt_ms.store(rtt, Ordering::Relaxed);

                if update_tx.send(rtt as u32).await.is_err() {
                    break;
                }
            }
        });

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LoopbackPeers, QuicClientTransport, QuicServerListener};
    use perigee_protocol::{
        ControlMessage, ElementState, HandshakeMessage, InputEvent, MouseButtonCode, PixelFormat,
        VideoCodec, VideoFrameMessage,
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

    async fn recv_datagram_bounded(
        conn: &QuicConnectionManager,
        deadline: Duration,
    ) -> anyhow::Result<WireMessage> {
        tokio::time::timeout(deadline, conn.recv_datagram())
            .await
            .map_err(|_| anyhow::anyhow!("timed out after {deadline:?} waiting for datagram"))?
    }

    async fn send_datagram_until_confirmed(
        conn: &QuicConnectionManager,
        msg: &WireMessage,
        mut confirmed_rx: tokio::sync::oneshot::Receiver<()>,
    ) -> anyhow::Result<()> {
        let mut interval = tokio::time::interval(DATAGRAM_RETRY_INTERVAL);
        tokio::time::timeout(TEST_TIMEOUT, async {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut confirmed_rx => return Ok(()),
                    _ = interval.tick() => {
                        conn.send_datagram(msg)?;
                    }
                }
            }
        })
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "timed out after {TEST_TIMEOUT:?} waiting for datagram delivery confirmation"
            )
        })?
    }

    #[tokio::test]
    async fn test_bounded_datagram_retry_helper_succeeds_after_drop() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();

        let (start_retry_tx, start_retry_rx) = tokio::sync::oneshot::channel();
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();

        let server_handle = tokio::spawn(async move {
            let conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");

            // Simulate a dropped datagram: no packet arrives within 50 ms, so the bounded
            // helper must return Err promptly rather than hanging.
            let started = std::time::Instant::now();
            let timed_out = recv_datagram_bounded(&conn, Duration::from_millis(50)).await;
            assert!(
                timed_out.is_err(),
                "bounded datagram wait must return Err when no datagram arrives"
            );
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "bounded datagram wait took too long: {:?}",
                started.elapsed()
            );

            let _ = start_retry_tx.send(());

            let msg = recv_datagram_bounded(&conn, TEST_TIMEOUT)
                .await
                .expect("Server failed to receive retried datagram");
            let _ = ack_tx.send(());
            (listener, conn, msg)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client.connect_mtls(addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect");

        with_timeout("server ready for retry", start_retry_rx)
            .await
            .expect("server ready signal dropped");

        let probe = WireMessage::Control(ControlMessage::FrameAck {
            frame_id: 99,
            monitor_id: 0,
            render_delay_us: 120,
        });
        send_datagram_until_confirmed(&client_conn, &probe, ack_rx)
            .await
            .expect("Client failed to deliver retried datagram");

        let (_listener, _server_conn, received) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(received, probe);
        assert!(client_conn.metrics.datagrams_sent.load(Ordering::Relaxed) >= 1);
    }

    #[tokio::test]
    async fn test_quic_loopback_handshake_and_datagram() {
        let peers = LoopbackPeers::generate().unwrap();
        let server_cfg = QuicTransportConfig::default();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            server_cfg,
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();

        let (dgram_ack_tx, dgram_ack_rx) = tokio::sync::oneshot::channel();
        let server_handle = tokio::spawn(async move {
            let conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let msg = recv_datagram_bounded(&conn, TEST_TIMEOUT)
                .await
                .expect("Server failed to read datagram");
            let _ = dgram_ack_tx.send(());
            assert!(conn.metrics.datagrams_received.load(Ordering::Relaxed) >= 1);
            assert!(conn.metrics.bytes_received.load(Ordering::Relaxed) > 0);
            (conn.peer_cert_sha256(), msg)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client.connect_mtls(addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect");

        let input_msg = WireMessage::Input(InputEvent::MouseButton {
            button: MouseButtonCode::Left,
            state: ElementState::Pressed,
            x: 512.0,
            y: 384.0,
        });
        send_datagram_until_confirmed(&client_conn, &input_msg, dgram_ack_rx)
            .await
            .expect("Client failed to deliver datagram");
        assert!(client_conn.metrics.datagrams_sent.load(Ordering::Relaxed) >= 1);
        assert!(client_conn.metrics.bytes_sent.load(Ordering::Relaxed) > 0);

        let (server_cert_hash, received) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(received, input_msg);
        assert_eq!(client_conn.peer_cert_sha256(), server_cert_hash);
    }

    #[tokio::test]
    async fn test_quic_loopback_length_prefixed_unidirectional_stream() {
        let peers = LoopbackPeers::generate().unwrap();
        let server_cfg = QuicTransportConfig::default();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            server_cfg,
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();

        let expected_video = WireMessage::Video(VideoFrameMessage {
            frame_id: 42,
            monitor_id: 1,
            timestamp_us: 16_666,
            codec: VideoCodec::AV1,
            is_keyframe: true,
            width: 1920,
            height: 1080,
            stride: 1920 * 4,
            format: PixelFormat::Bgra8,
            payload: vec![0xAB; 4096],
        });
        let video_for_server = expected_video.clone();

        let server_handle = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");

            // Receive ClientHello on unidirectional stream from client
            let client_hello =
                with_timeout("server recv_uni_message", server_conn.recv_uni_message())
                    .await
                    .expect("Server failed to receive unidirectional message");

            // Send length-prefixed VideoFrameMessage on unidirectional stream to client
            with_timeout(
                "server send_uni_message",
                server_conn.send_uni_message(&video_for_server),
            )
            .await
            .expect("Server failed to send unidirectional video frame");

            assert!(server_conn.metrics.bytes_received.load(Ordering::Relaxed) > 4);
            assert!(server_conn.metrics.bytes_sent.load(Ordering::Relaxed) > 4096);
            (listener, server_conn, client_hello)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client.connect_mtls(addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect");

        let hello_msg = WireMessage::Handshake(HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "client-loopback-01".to_string(),
            client_name: "Perigee Test Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        });

        with_timeout(
            "client send_uni_message",
            client_conn.send_uni_message(&hello_msg),
        )
        .await
        .expect("Client failed to send unidirectional handshake");

        let received_video =
            with_timeout("client recv_uni_message", client_conn.recv_uni_message())
                .await
                .expect("Client failed to receive unidirectional video frame");

        let (_listener, _server_conn, received_hello) =
            with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(received_hello, hello_msg);
        assert_eq!(received_video, expected_video);
        assert!(client_conn.metrics.bytes_sent.load(Ordering::Relaxed) > 4);
        assert!(client_conn.metrics.bytes_received.load(Ordering::Relaxed) > 4096);
    }

    #[tokio::test]
    async fn test_quic_loopback_combined_datagram_and_uni_stream_with_metrics_monitor() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();

        let (dgram_ack_tx, dgram_ack_rx) = tokio::sync::oneshot::channel();
        let server_handle = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");

            let uni_msg = with_timeout("server recv_uni_message", server_conn.recv_uni_message())
                .await
                .expect("Server failed to recv uni stream");
            let dgram_msg = recv_datagram_bounded(&server_conn, TEST_TIMEOUT)
                .await
                .expect("Server failed to recv datagram");
            let _ = dgram_ack_tx.send(());

            (uni_msg, dgram_msg)
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = with_timeout(
            "client connect_mtls",
            client.connect_mtls(addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect");

        let (rtt_tx, mut rtt_rx) = mpsc::channel(4);
        with_timeout(
            "start_metrics_monitor",
            client_conn.start_metrics_monitor(rtt_tx),
        )
        .await
        .expect("Failed to start metrics monitor");

        let first_rtt = with_timeout("initial RTT sample", rtt_rx.recv())
            .await
            .expect("Expected initial RTT sample");
        assert!(first_rtt < 5_000);

        let video_msg = WireMessage::Video(VideoFrameMessage {
            frame_id: 1,
            monitor_id: 0,
            timestamp_us: 1000,
            codec: VideoCodec::AV1,
            is_keyframe: true,
            width: 1280,
            height: 720,
            stride: 1280 * 4,
            format: PixelFormat::Rgba8,
            payload: vec![0x55; 512],
        });
        let ack_msg = WireMessage::Control(ControlMessage::FrameAck {
            frame_id: 1,
            monitor_id: 0,
            render_delay_us: 450,
        });

        with_timeout(
            "client send_uni_message",
            client_conn.send_uni_message(&video_msg),
        )
        .await
        .expect("Failed to send uni stream");
        send_datagram_until_confirmed(&client_conn, &ack_msg, dgram_ack_rx)
            .await
            .expect("Failed to deliver datagram");

        let (srv_uni, srv_dgram) = with_timeout("server handle", server_handle).await.unwrap();
        assert_eq!(srv_uni, video_msg);
        assert_eq!(srv_dgram, ack_msg);
    }

    #[tokio::test]
    async fn test_send_uni_message_acked_survives_immediate_close() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let msg = with_timeout("server recv_uni_message", conn.recv_uni_message())
                .await
                .expect("message lost");
            (listener, msg)
        });
        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let conn = with_timeout(
            "client connect_mtls",
            client.connect_mtls(addr, peers.client_auth()),
        )
        .await
        .expect("Client failed to connect");
        let msg = WireMessage::Control(ControlMessage::Disconnect {
            reason: String::from("bye"),
        });
        with_timeout("send_uni_message_acked", conn.send_uni_message_acked(&msg))
            .await
            .expect("acked send failed");
        conn.connection.close(0u32.into(), b"done");
        let (_listener, received) = with_timeout("server handle", server).await.unwrap();
        assert_eq!(received, msg);
    }
}
