//! Frontend-agnostic connect flow: resolve the target, open the QUIC connection, run the session handshake, and hand back a live ClientSession.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use perigee_net::{
    ClientAuth, IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NODE_KEY_LEN, NodeIdentity,
    QuicClientTransport, QuicTransportConfig, TrustedKeys, VpnInterfaceBinding,
};
use perigee_protocol::{InputEvent, MonitorInfo};
use tokio::sync::{mpsc, watch};

use crate::bridge::QuicSessionBridge;
use crate::render::DecodedFrameSurface;
use crate::session::{SessionConfig, SessionState, VirtualChannelManager};

/// Default QUIC port used when a target host address omits `:port`.
pub const DEFAULT_PERIGEE_PORT: u16 = 4433;

/// Default maximum time to wait for a session handshake response after QUIC connects.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounded timeout for tearing down a spawned bridge after handshake failure, timeout, or cancel.
const DISCONNECT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(4);

/// Default initial backoff delay before the first automatic reconnect attempt.
pub const DEFAULT_RECONNECT_INITIAL_BACKOFF: Duration = Duration::from_millis(500);

/// Default maximum backoff delay between automatic reconnect attempts.
pub const DEFAULT_RECONNECT_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Bounded exponential backoff policy for automatic session reconnect loops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    /// Maximum number of reconnect attempts before terminating (`None` retries until cancelled).
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_backoff: DEFAULT_RECONNECT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_RECONNECT_MAX_BACKOFF,
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Computes the bounded exponential backoff delay for `attempt` (1-indexed).
    ///
    /// Returns `initial_backoff.min(max_backoff)` for `attempt <= 1` and doubles
    /// on each subsequent attempt without integer overflow, capped at `max_backoff`.
    pub fn backoff_for_attempt(&self, attempt: u32) -> Duration {
        if attempt <= 1 {
            return self.initial_backoff.min(self.max_backoff);
        }
        let shift = (attempt - 1).min(30);
        self.initial_backoff
            .saturating_mul(1u32 << shift)
            .min(self.max_backoff)
    }
}

/// Parses or resolves a target host address string into a [`SocketAddr`].
///
/// Accepts `ip:port`, `[ipv6]:port`, bare IP addresses (defaulting to port `4433`),
/// and `hostname:port` / `hostname` strings via [`ToSocketAddrs`].
pub fn resolve_host_addr(target: &str) -> Result<SocketAddr> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        bail!("Connection target host address must not be empty");
    }

    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }

    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PERIGEE_PORT));
    }

    let with_default_port = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:{DEFAULT_PERIGEE_PORT}")
    };

    let mut resolved = with_default_port
        .to_socket_addrs()
        .with_context(|| format!("Failed to resolve target host address '{trimmed}'"))?;
    resolved
        .next()
        .ok_or_else(|| anyhow!("No socket addresses resolved for '{trimmed}'"))
}

/// The `known_hosts` label for a connect target: trimmed, lowercased, with the default port
/// `4433` added when none is given; IP literals in [`SocketAddr`] form (IPv6 in brackets).
/// Names are not resolved, so `host.example.com` and `192.0.2.10` stay different labels.
pub fn canonical_target(target: &str) -> Result<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        bail!("Connection target host address must not be empty");
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr.to_string());
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PERIGEE_PORT).to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains(':') {
        Ok(lower)
    } else {
        Ok(format!("{lower}:{DEFAULT_PERIGEE_PORT}"))
    }
}

/// Parses an optional interface specification into a [`VpnInterfaceBinding`].
pub fn parse_interface_binding(spec: Option<&str>) -> VpnInterfaceBinding {
    let Some(raw) = spec else {
        return VpnInterfaceBinding::DefaultSystemRoute;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        VpnInterfaceBinding::DefaultSystemRoute
    } else if let Ok(ip) = trimmed.parse::<IpAddr>() {
        VpnInterfaceBinding::SpecificIp(ip)
    } else {
        VpnInterfaceBinding::InterfaceName(trimmed.to_string())
    }
}

/// Mutual-TLS credentials from a Perigee config directory: this machine's node identity
/// (`identity.key`, created on first use) and the host key for `target`, which is
/// `host_key_override` when given, else the pin saved in `known_hosts` under the label [`canonical_target`] gives for `target`.
pub fn load_client_auth(
    config_dir: &Path,
    target: &str,
    host_key_override: Option<[u8; NODE_KEY_LEN]>,
) -> Result<ClientAuth> {
    let identity = Arc::new(NodeIdentity::load_or_create(
        &config_dir.join(IDENTITY_FILE_NAME),
    )?);
    let label = canonical_target(target)?;
    let host_key = match host_key_override {
        Some(key) => key,
        None => TrustedKeys::load(config_dir.join(KNOWN_HOSTS_FILE_NAME))?
            .find_by_label(&label)
            .map(|entry| entry.key)
            .ok_or_else(|| {
                anyhow!(
                    "no pinned host key for '{label}': run `perigee trust add {label} <KEY>` with the key `perigee-host identity` prints, or pass --host-key"
                )
            })?,
    };
    Ok(ClientAuth { identity, host_key })
}

/// Options controlling how [`connect`] establishes a [`ClientSession`].
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub target: String,
    pub interface: Option<String>,
    pub handshake_timeout: Duration,
    pub session: SessionConfig,
    /// This machine's node identity and the pinned host key; every session uses mutual TLS.
    pub auth: ClientAuth,
}

impl ConnectOptions {
    /// Creates default connection options for `target`, authenticated with `auth`.
    pub fn new(target: impl Into<String>, auth: ClientAuth) -> Self {
        let target = target.into();
        let session = SessionConfig {
            host_address: target.clone(),
            ..Default::default()
        };
        Self {
            target,
            interface: None,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            session,
            auth,
        }
    }
}

/// An established, authenticated client session with an active QUIC transport bridge.
pub struct ClientSession {
    pub target_addr: SocketAddr,
    pub interface_binding: VpnInterfaceBinding,
    pub bridge: Arc<QuicSessionBridge>,
    pub state_rx: watch::Receiver<SessionState>,
    pub input_tx: mpsc::Sender<InputEvent>,
    video_rx: Option<mpsc::Receiver<DecodedFrameSurface>>,
}

impl ClientSession {
    /// Takes ownership of the decoded video frame receiver, if not already taken.
    pub fn take_video_rx(&mut self) -> Option<mpsc::Receiver<DecodedFrameSurface>> {
        self.video_rx.take()
    }

    /// Returns the current [`SessionState`] of this session.
    pub fn state(&self) -> SessionState {
        self.state_rx.borrow().clone()
    }

    /// Returns the SHA-256 digest of the host's TLS 1.3 leaf certificate.
    pub fn peer_cert_sha256(&self) -> Option<[u8; 32]> {
        self.bridge.peer_cert_sha256()
    }

    /// Returns the host's Ed25519 node key (the pinned key the session was made with).
    pub fn peer_node_key(&self) -> Option<[u8; NODE_KEY_LEN]> {
        self.bridge.connection.peer_node_key()
    }

    /// Subscribes to live host display topology updates for this session.
    pub fn subscribe_topology(&self) -> watch::Receiver<Vec<MonitorInfo>> {
        self.bridge.pipeline.subscribe_topology()
    }

    /// Returns a snapshot of the latest host monitor layout for this session.
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.bridge.pipeline.monitors()
    }

    /// Sends a display resize request to the host over the active QUIC session.
    pub async fn send_resize_request(
        &self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<()> {
        self.bridge
            .pipeline
            .send_resize_request(monitor_id, width, height, scale_factor)
            .await
    }

    /// Attempts to enqueue a display resize request without blocking, returning `true` if queued.
    pub fn try_send_resize_request(
        &self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> bool {
        self.bridge
            .pipeline
            .try_send_resize_request(monitor_id, width, height, scale_factor)
    }

    /// Cleanly disconnects the session: notifies the host, closes the QUIC connection,
    /// marks the session `Terminated`, and drains spawned pipeline and bridge tasks.
    pub async fn disconnect(&self, reason: &str) {
        self.bridge.disconnect(reason).await
    }
}

/// Resolves `options.target`, connects over QUIC, runs the initial session handshake,
/// and returns a [`ClientSession`] once the host accepts the session (`SessionState::Active`).
pub async fn connect(options: ConnectOptions) -> Result<ClientSession> {
    let channel_manager = Arc::new(if options.session.enable_clipboard {
        VirtualChannelManager::new()
    } else {
        VirtualChannelManager::new_in_memory()
    });
    connect_with_channel_manager(options, channel_manager).await
}

enum ConnectAttemptOutcome {
    Connected(ClientSession),
    Cancelled,
    Failed(anyhow::Error),
}

async fn wait_for_optional_cancel(cancel_rx: Option<&mut watch::Receiver<bool>>) {
    match cancel_rx {
        Some(rx) => wait_for_cancel(rx).await,
        None => std::future::pending().await,
    }
}

async fn connect_with_channel_manager_cancellable(
    options: ConnectOptions,
    channel_manager: Arc<VirtualChannelManager>,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> ConnectAttemptOutcome {
    if let Some(rx) = cancel_rx.as_deref_mut()
        && *rx.borrow_and_update()
    {
        return ConnectAttemptOutcome::Cancelled;
    }

    let target_label = options.target.clone();
    let target_addr = match resolve_host_addr(&options.target)
        .with_context(|| format!("Failed to resolve target '{target_label}'"))
    {
        Ok(addr) => addr,
        Err(err) => return ConnectAttemptOutcome::Failed(err),
    };
    let interface_binding = parse_interface_binding(options.interface.as_deref());
    let transport_config = QuicTransportConfig {
        interface_binding: interface_binding.clone(),
        ..Default::default()
    };

    let timeout = options.handshake_timeout;
    let deadline = tokio::time::Instant::now() + timeout;
    let transport = QuicClientTransport::new(transport_config);

    let conn = tokio::select! {
        biased;
        () = wait_for_optional_cancel(cancel_rx.as_deref_mut()) => {
            return ConnectAttemptOutcome::Cancelled;
        }
        dial_res = tokio::time::timeout_at(
            deadline,
            transport.connect_mtls(target_addr, options.auth.clone()),
        ) => match dial_res {
            Ok(Ok(conn)) => conn,
            Ok(Err(err)) => {
                return ConnectAttemptOutcome::Failed(err.context(format!(
                    "Failed to establish QUIC connection to '{target_label}' ({target_addr})"
                )));
            }
            Err(_) => {
                return ConnectAttemptOutcome::Failed(
                    anyhow!("QUIC connect to {target_addr} timed out after {timeout:?}")
                        .context(format!("Handshake with '{target_label}' timed out")),
                );
            }
        }
    };

    if let Some(rx) = cancel_rx.as_deref_mut()
        && *rx.borrow_and_update()
    {
        conn.connection.close(0u32.into(), b"reconnect cancelled");
        return ConnectAttemptOutcome::Cancelled;
    }

    let (bridge, mut state_rx, video_rx, input_tx) = QuicSessionBridge::spawn_with_channel_manager(
        options.session,
        Arc::new(conn),
        channel_manager,
    );
    let bridge = Arc::new(bridge);

    let wait_outcome = tokio::select! {
        biased;
        () = wait_for_optional_cancel(cancel_rx.as_deref_mut()) => None,
        wait_res = tokio::time::timeout_at(deadline, async {
            loop {
                let current = state_rx.borrow_and_update().clone();
                match current {
                    SessionState::Active => return Ok(()),
                    SessionState::Terminated { reason } => {
                        return Err(anyhow!("host rejected the session: {reason}"));
                    }
                    _ => {}
                }
                if state_rx.changed().await.is_err() {
                    return Err(anyhow!(
                        "session pipeline closed before completing handshake"
                    ));
                }
            }
        }) => Some(wait_res),
    };

    match wait_outcome {
        None => {
            let _ = tokio::time::timeout(
                DISCONNECT_CLEANUP_TIMEOUT,
                bridge.disconnect("reconnect cancelled"),
            )
            .await;
            ConnectAttemptOutcome::Cancelled
        }
        Some(Ok(Ok(()))) => {
            if let Some(rx) = cancel_rx
                && *rx.borrow_and_update()
            {
                let _ = tokio::time::timeout(
                    DISCONNECT_CLEANUP_TIMEOUT,
                    bridge.disconnect("reconnect cancelled"),
                )
                .await;
                return ConnectAttemptOutcome::Cancelled;
            }
            ConnectAttemptOutcome::Connected(ClientSession {
                target_addr,
                interface_binding,
                bridge,
                state_rx,
                input_tx,
                video_rx: Some(video_rx),
            })
        }
        Some(Ok(Err(err))) => {
            let _ = tokio::time::timeout(
                DISCONNECT_CLEANUP_TIMEOUT,
                bridge.disconnect("handshake failed"),
            )
            .await;
            ConnectAttemptOutcome::Failed(
                err.context(format!("Handshake with '{target_label}' failed")),
            )
        }
        Some(Err(_)) => {
            let _ = tokio::time::timeout(
                DISCONNECT_CLEANUP_TIMEOUT,
                bridge.disconnect("handshake failed"),
            )
            .await;
            ConnectAttemptOutcome::Failed(
                anyhow!("no handshake response from {target_addr} within {timeout:?}")
                    .context(format!("Handshake with '{target_label}' timed out")),
            )
        }
    }
}

/// Like [`connect`], but injects an explicit [`VirtualChannelManager`] into the session bridge.
pub async fn connect_with_channel_manager(
    options: ConnectOptions,
    channel_manager: Arc<VirtualChannelManager>,
) -> Result<ClientSession> {
    match connect_with_channel_manager_cancellable(options, channel_manager, None).await {
        ConnectAttemptOutcome::Connected(session) => Ok(session),
        ConnectAttemptOutcome::Failed(err) => Err(err),
        ConnectAttemptOutcome::Cancelled => Err(anyhow!("connect cancelled")),
    }
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow_and_update() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Repeatedly attempts to establish a [`ClientSession`] using bounded exponential backoff
/// from `policy`, publishing [`SessionState::Reconnecting`] transitions to `status_tx`
/// until a connection succeeds, `policy.max_attempts` is exhausted, or `cancel_rx` becomes `true`.
pub async fn connect_with_reconnect(
    options: ConnectOptions,
    policy: ReconnectPolicy,
    initial_reason: impl Into<String>,
    cancel_rx: watch::Receiver<bool>,
    status_tx: Option<&watch::Sender<SessionState>>,
) -> Result<ClientSession> {
    let enable_clipboard = options.session.enable_clipboard;
    connect_with_reconnect_using(
        options,
        policy,
        initial_reason,
        cancel_rx,
        status_tx,
        move || {
            Arc::new(if enable_clipboard {
                VirtualChannelManager::new()
            } else {
                VirtualChannelManager::new_in_memory()
            })
        },
    )
    .await
}

/// Like [`connect_with_reconnect`], but constructs a fresh [`VirtualChannelManager`] for each
/// attempt using `make_channel_manager`.
pub async fn connect_with_reconnect_using<F>(
    options: ConnectOptions,
    policy: ReconnectPolicy,
    initial_reason: impl Into<String>,
    mut cancel_rx: watch::Receiver<bool>,
    status_tx: Option<&watch::Sender<SessionState>>,
    mut make_channel_manager: F,
) -> Result<ClientSession>
where
    F: FnMut() -> Arc<VirtualChannelManager>,
{
    let mut last_reason = initial_reason.into();
    let mut attempt: u32 = 1;

    loop {
        if let Some(max) = policy.max_attempts
            && attempt > max
        {
            let reason = format!("reconnect exhausted after {max} attempt(s): {last_reason}");
            if let Some(tx) = status_tx {
                let _ = tx.send(SessionState::Terminated {
                    reason: reason.clone(),
                });
            }
            return Err(anyhow!(reason));
        }

        if *cancel_rx.borrow_and_update() {
            if let Some(tx) = status_tx {
                let _ = tx.send(SessionState::Terminated {
                    reason: String::from("reconnect cancelled"),
                });
            }
            return Err(anyhow!("reconnect cancelled"));
        }

        if let Some(tx) = status_tx {
            let _ = tx.send(SessionState::Reconnecting {
                attempt,
                reason: last_reason.clone(),
            });
        }

        let backoff = policy.backoff_for_attempt(attempt);
        tokio::select! {
            biased;
            () = wait_for_cancel(&mut cancel_rx) => {
                if let Some(tx) = status_tx {
                    let _ = tx.send(SessionState::Terminated {
                        reason: String::from("reconnect cancelled"),
                    });
                }
                return Err(anyhow!("reconnect cancelled"));
            }
            () = tokio::time::sleep(backoff) => {}
        }

        match connect_with_channel_manager_cancellable(
            options.clone(),
            make_channel_manager(),
            Some(&mut cancel_rx),
        )
        .await
        {
            ConnectAttemptOutcome::Connected(session) => {
                if let Some(tx) = status_tx {
                    let _ = tx.send(SessionState::Active);
                }
                return Ok(session);
            }
            ConnectAttemptOutcome::Cancelled => {
                if let Some(tx) = status_tx {
                    let _ = tx.send(SessionState::Terminated {
                        reason: String::from("reconnect cancelled"),
                    });
                }
                return Err(anyhow!("reconnect cancelled"));
            }
            ConnectAttemptOutcome::Failed(err) => {
                last_reason = format!("{err:#}");
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perigee_net::{LoopbackPeers, QuicServerListener};
    use perigee_protocol::{HandshakeMessage, WireMessage};

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    async fn with_timeout<F, T>(label: &str, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        tokio::time::timeout(TEST_TIMEOUT, fut)
            .await
            .unwrap_or_else(|_| panic!("timed out after {TEST_TIMEOUT:?} waiting for {label}"))
    }

    #[test]
    fn test_resolve_host_addr() {
        let addr = resolve_host_addr("192.0.2.10:5000").unwrap();
        assert_eq!(addr, "192.0.2.10:5000".parse::<SocketAddr>().unwrap());

        let addr_default = resolve_host_addr("192.0.2.10").unwrap();
        assert_eq!(
            addr_default,
            SocketAddr::new("192.0.2.10".parse().unwrap(), DEFAULT_PERIGEE_PORT)
        );

        let v6 = resolve_host_addr("[2001:db8::1]:5000").unwrap();
        assert_eq!(v6, "[2001:db8::1]:5000".parse::<SocketAddr>().unwrap());

        assert!(resolve_host_addr("").is_err());

        let localhost = resolve_host_addr("localhost").unwrap();
        assert_eq!(localhost.port(), DEFAULT_PERIGEE_PORT);
    }

    #[test]
    fn test_canonical_target() {
        assert_eq!(canonical_target("192.0.2.10").unwrap(), "192.0.2.10:4433");
        assert_eq!(
            canonical_target(" 192.0.2.10:5000 ").unwrap(),
            "192.0.2.10:5000"
        );
        assert_eq!(
            canonical_target("2001:db8::1").unwrap(),
            "[2001:db8::1]:4433"
        );
        assert_eq!(
            canonical_target("Host.Example.com").unwrap(),
            "host.example.com:4433"
        );
        assert_eq!(
            canonical_target("host.example.com:4433").unwrap(),
            "host.example.com:4433"
        );
        assert!(canonical_target("  ").is_err());
    }

    #[test]
    fn test_parse_interface_binding() {
        assert_eq!(
            parse_interface_binding(None),
            VpnInterfaceBinding::DefaultSystemRoute
        );
        assert_eq!(
            parse_interface_binding(Some(" ")),
            VpnInterfaceBinding::DefaultSystemRoute
        );
        assert_eq!(
            parse_interface_binding(Some("192.0.2.2")),
            VpnInterfaceBinding::SpecificIp("192.0.2.2".parse().unwrap())
        );
        assert_eq!(
            parse_interface_binding(Some("wg0")),
            VpnInterfaceBinding::InterfaceName(String::from("wg0"))
        );
    }

    #[tokio::test]
    async fn test_connect_succeeds_after_auth_response() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();
        let expected_cert_hash = listener.server_cert_sha256;

        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to read ClientHello");
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));

            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-connect-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse");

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

        assert_eq!(session.state(), SessionState::Active);
        assert_eq!(session.peer_cert_sha256(), Some(expected_cert_hash));
        assert!(session.take_video_rx().is_some());
        assert!(session.take_video_rx().is_none());

        session.bridge.stop();
        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_connect_fails_when_host_rejects() {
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
                .expect("Failed to read ClientHello");

            with_timeout(
                "server send rejection AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: false,
                        session_token: None,
                        error_message: Some(String::from("denied")),
                    },
                )),
            )
            .await
            .expect("Failed to send rejection AuthResponse");

            (listener, server_conn)
        });

        let result = with_timeout(
            "client connect rejection",
            connect_with_channel_manager(
                ConnectOptions::new(server_addr.to_string(), peers.client_auth()),
                Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await;
        let Err(err) = result else {
            panic!("expected connect to fail when host rejects");
        };
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains("denied"),
            "expected error to contain 'denied', got: {err_text}"
        );

        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_connect_times_out_without_response() {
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
            let _ = with_timeout("server connection close", server_conn.connection.closed()).await;
            (listener, server_conn)
        });

        let mut opts = ConnectOptions::new(server_addr.to_string(), peers.client_auth());
        opts.handshake_timeout = Duration::from_millis(300);

        let result = tokio::time::timeout(
            Duration::from_secs(2),
            connect_with_channel_manager(opts, Arc::new(VirtualChannelManager::new_in_memory())),
        )
        .await
        .expect("connect should time out within 2s");

        let Err(err) = result else {
            panic!("expected connect to time out");
        };
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains("no handshake response"),
            "expected error to contain 'no handshake response', got: {err_text}"
        );

        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_connect_mtls_with_pinned_host_key() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind mutual-TLS listener");
        let server_addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let _hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to read ClientHello");
            with_timeout(
                "server send AuthResponse",
                server_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-mtls-01")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse");
            (listener, server_conn)
        });

        let options = ConnectOptions::new(server_addr.to_string(), peers.client_auth());
        let session = with_timeout(
            "client mTLS connect",
            connect_with_channel_manager(options, Arc::new(VirtualChannelManager::new_in_memory())),
        )
        .await
        .expect("mTLS connect should succeed");

        assert_eq!(session.state(), SessionState::Active);
        assert_eq!(session.peer_node_key(), Some(peers.host.public_key()));

        with_timeout("client disconnect", session.disconnect("test done")).await;
        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_connect_mtls_refuses_wrong_host_key() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind mutual-TLS listener");
        let server_addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await;
            listener
        });

        let options = ConnectOptions::new(
            server_addr.to_string(),
            ClientAuth {
                identity: peers.client.clone(),
                host_key: [0u8; 32],
            },
        );
        let Err(err) = with_timeout(
            "client mTLS connect wrong host key",
            connect_with_channel_manager(options, Arc::new(VirtualChannelManager::new_in_memory())),
        )
        .await
        else {
            panic!("connect must refuse a host whose key is not pinned");
        };
        assert!(
            format!("{err:#}").contains("mutual-TLS"),
            "unexpected error: {err:#}"
        );
        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[test]
    fn test_reconnect_policy_exponential_backoff_bounds() {
        let default_policy = ReconnectPolicy::default();
        assert_eq!(
            default_policy.initial_backoff,
            DEFAULT_RECONNECT_INITIAL_BACKOFF
        );
        assert_eq!(default_policy.max_backoff, DEFAULT_RECONNECT_MAX_BACKOFF);
        assert_eq!(default_policy.max_attempts, None);

        let policy = ReconnectPolicy {
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_attempts: None,
        };
        assert_eq!(policy.backoff_for_attempt(0), Duration::from_millis(500));
        assert_eq!(policy.backoff_for_attempt(1), Duration::from_millis(500));
        assert_eq!(policy.backoff_for_attempt(2), Duration::from_secs(1));
        assert_eq!(policy.backoff_for_attempt(3), Duration::from_secs(2));
        assert_eq!(policy.backoff_for_attempt(10), Duration::from_secs(30));
        assert_eq!(
            policy.backoff_for_attempt(u32::MAX),
            Duration::from_secs(30)
        );

        let clamped = ReconnectPolicy {
            initial_backoff: Duration::from_secs(60),
            max_backoff: Duration::from_secs(10),
            max_attempts: Some(3),
        };
        assert_eq!(clamped.backoff_for_attempt(0), Duration::from_secs(10));
        assert_eq!(clamped.backoff_for_attempt(1), Duration::from_secs(10));
        assert_eq!(
            clamped.backoff_for_attempt(u32::MAX),
            Duration::from_secs(10)
        );
    }

    #[tokio::test]
    async fn test_connect_with_reconnect_recovers_and_publishes_reconnecting_state() {
        let peers = LoopbackPeers::generate().unwrap();
        let first_listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind initial QUIC listener");
        let server_addr = first_listener.local_addr().unwrap();

        let server_auth = peers.server_auth();
        let server_task = tokio::spawn(async move {
            // Attempt 1: reject handshake, then close and reopen on the same loopback port.
            let first_conn = with_timeout("server accept attempt 1", first_listener.accept())
                .await
                .expect("Server failed to accept attempt 1");
            let _hello = with_timeout(
                "server recv ClientHello attempt 1",
                first_conn.recv_uni_message(),
            )
            .await
            .expect("Failed to read ClientHello on attempt 1");
            with_timeout(
                "server reject attempt 1",
                first_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: false,
                        session_token: None,
                        error_message: Some(String::from("host restarting")),
                    },
                )),
            )
            .await
            .expect("Failed to send rejection on attempt 1");
            first_conn.connection.close(0u32.into(), b"restarting");
            drop(first_conn);
            first_listener.endpoint.close(0u32.into(), b"restarting");
            first_listener.endpoint.wait_idle().await;
            drop(first_listener);

            let reopened_listener = {
                let mut attempts = 0u32;
                loop {
                    match QuicServerListener::bind_mtls(
                        server_addr,
                        QuicTransportConfig::default(),
                        server_auth.clone(),
                    ) {
                        Ok(listener) => break listener,
                        Err(err) if attempts < 20 => {
                            attempts += 1;
                            tokio::time::sleep(Duration::from_millis(10)).await;
                            let _ = err;
                        }
                        Err(err) => {
                            panic!("Failed to reopen QUIC listener on loopback port: {err:#}")
                        }
                    }
                }
            };

            let second_conn = with_timeout("server accept attempt 2", reopened_listener.accept())
                .await
                .expect("Server failed to accept attempt 2");
            let hello = with_timeout(
                "server recv ClientHello attempt 2",
                second_conn.recv_uni_message(),
            )
            .await
            .expect("Failed to read ClientHello on attempt 2");
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));
            with_timeout(
                "server send AuthResponse attempt 2",
                second_conn.send_uni_message(&WireMessage::Handshake(
                    HandshakeMessage::AuthResponse {
                        success: true,
                        session_token: Some(String::from("tok-reconnect-02")),
                        error_message: None,
                    },
                )),
            )
            .await
            .expect("Failed to send AuthResponse on attempt 2");
            (reopened_listener, second_conn)
        });

        let (status_tx, mut status_rx) = watch::channel(SessionState::Connecting);
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let status_observer = tokio::spawn(async move {
            let mut observed = Vec::new();
            while status_rx.changed().await.is_ok() {
                let state = status_rx.borrow().clone();
                let is_active = matches!(state, SessionState::Active);
                observed.push(state);
                if is_active {
                    break;
                }
            }
            observed
        });

        let policy = ReconnectPolicy {
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(80),
            max_attempts: Some(5),
        };
        let options = ConnectOptions::new(server_addr.to_string(), peers.client_auth());
        let session = with_timeout(
            "connect_with_reconnect_using",
            connect_with_reconnect_using(
                options,
                policy,
                "connection lost",
                cancel_rx,
                Some(&status_tx),
                || Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("reconnect should recover and return a live session");

        assert_eq!(session.state(), SessionState::Active);

        let observed = with_timeout("status observer", status_observer)
            .await
            .unwrap();
        assert!(
            observed
                .iter()
                .any(|s| matches!(s, SessionState::Reconnecting { attempt: 1, .. })),
            "expected SessionState::Reconnecting {{ attempt: 1, .. }}, observed: {observed:?}"
        );
        assert!(
            observed
                .iter()
                .any(|s| matches!(s, SessionState::Reconnecting { attempt: 2, .. })),
            "expected SessionState::Reconnecting {{ attempt: 2, .. }}, observed: {observed:?}"
        );
        assert_eq!(observed.last(), Some(&SessionState::Active));

        with_timeout("client disconnect", session.disconnect("test done")).await;
        let _ = with_timeout("server task", server_task).await.unwrap();
    }

    #[tokio::test]
    async fn test_connect_with_reconnect_respects_max_attempts_and_cancel() {
        let peers = LoopbackPeers::generate().unwrap();

        // (a) Unreachable port with max_attempts: Some(2) fails and sets SessionState::Terminated.
        let probe_socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let unused_addr = probe_socket.local_addr().unwrap();
        drop(probe_socket);

        let (status_tx, status_rx) = watch::channel(SessionState::Connecting);
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let mut options = ConnectOptions::new(unused_addr.to_string(), peers.client_auth());
        options.handshake_timeout = Duration::from_millis(200);
        let policy = ReconnectPolicy {
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(20),
            max_attempts: Some(2),
        };

        let attempt_start = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            connect_with_reconnect_using(
                options,
                policy,
                "peer unreachable",
                cancel_rx,
                Some(&status_tx),
                || Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("max_attempts reconnect should finish within 3s");
        assert!(
            attempt_start.elapsed() < Duration::from_secs(3),
            "expected bounded dead-host reconnect well under 5s, took {:?}",
            attempt_start.elapsed()
        );
        let Err(err) = result else {
            panic!("expected reconnect to fail after exhausting max_attempts");
        };
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains('2'),
            "expected error to mention max attempts (2), got: {err_text}"
        );
        assert!(
            matches!(&*status_rx.borrow(), SessionState::Terminated { .. }),
            "expected SessionState::Terminated, got: {:?}",
            *status_rx.borrow()
        );

        // (b) Cancelling during a 10 s backoff returns Err within 250 ms.
        let (cancel_status_tx, cancel_status_rx) = watch::channel(SessionState::Connecting);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_options = ConnectOptions::new(unused_addr.to_string(), peers.client_auth());
        let long_backoff_policy = ReconnectPolicy {
            initial_backoff: Duration::from_secs(10),
            max_backoff: Duration::from_secs(10),
            max_attempts: None,
        };

        let cancel_trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let _ = cancel_tx.send(true);
        });

        let start = std::time::Instant::now();
        let cancel_result = tokio::time::timeout(
            Duration::from_millis(250),
            connect_with_reconnect_using(
                cancel_options,
                long_backoff_policy,
                "connection lost",
                cancel_rx,
                Some(&cancel_status_tx),
                || Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("cancelled reconnect must return within 250 ms");
        assert!(
            cancel_result.is_err(),
            "expected cancelled reconnect to return Err"
        );
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "expected cancellation within 250 ms, took {:?}",
            start.elapsed()
        );
        assert!(
            matches!(&*cancel_status_rx.borrow(), SessionState::Terminated { .. }),
            "expected SessionState::Terminated on cancel, got: {:?}",
            *cancel_status_rx.borrow()
        );
        let _ = cancel_trigger.await;
    }

    #[tokio::test]
    async fn test_connect_mtls_bounded_by_handshake_timeout() {
        let peers = LoopbackPeers::generate().unwrap();
        let probe_socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let unused_addr = probe_socket.local_addr().unwrap();
        drop(probe_socket);

        let mut options = ConnectOptions::new(unused_addr.to_string(), peers.client_auth());
        options.handshake_timeout = Duration::from_millis(150);

        let start = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            connect_with_channel_manager(options, Arc::new(VirtualChannelManager::new_in_memory())),
        )
        .await
        .expect("connect_mtls must respect handshake_timeout and fail well under 2s");
        let elapsed = start.elapsed();

        let Err(err) = result else {
            panic!("expected connect to unreachable UDP port to fail");
        };
        assert!(
            elapsed < Duration::from_secs(2),
            "expected connect_mtls timeout well under 2s, took {elapsed:?}"
        );
        let err_text = format!("{err:#}").to_lowercase();
        assert!(
            err_text.contains("timed out"),
            "expected timeout error, got: {err_text}"
        );
    }

    #[tokio::test]
    async fn test_reconnect_cancel_mid_handshake_disconnects_bridge() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let server_addr = listener.local_addr().unwrap();

        let (handshake_started_tx, handshake_started_rx) = tokio::sync::oneshot::channel();
        let server_task = tokio::spawn(async move {
            let server_conn = with_timeout("server accept", listener.accept())
                .await
                .expect("Server failed to accept");
            let hello = with_timeout("server recv ClientHello", server_conn.recv_uni_message())
                .await
                .expect("Failed to read ClientHello");
            assert!(matches!(
                hello,
                WireMessage::Handshake(HandshakeMessage::ClientHello { .. })
            ));
            let _ = handshake_started_tx.send(());
            // Intentionally withhold AuthResponse so the client stays mid-handshake until cancelled.
            let _ = with_timeout(
                "server observe bridge disconnect close",
                server_conn.connection.closed(),
            )
            .await;
            (listener, server_conn)
        });

        let (status_tx, status_rx) = watch::channel(SessionState::Connecting);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_trigger = tokio::spawn(async move {
            let _ = handshake_started_rx.await;
            let _ = cancel_tx.send(true);
        });

        let mut options = ConnectOptions::new(server_addr.to_string(), peers.client_auth());
        options.handshake_timeout = Duration::from_secs(10);
        let policy = ReconnectPolicy {
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(20),
            max_attempts: Some(3),
        };

        let start = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            connect_with_reconnect_using(
                options,
                policy,
                "connection lost",
                cancel_rx,
                Some(&status_tx),
                || Arc::new(VirtualChannelManager::new_in_memory()),
            ),
        )
        .await
        .expect("mid-handshake reconnect cancellation must return promptly");
        let elapsed = start.elapsed();

        let Err(err) = result else {
            panic!("expected cancelled reconnect to return Err");
        };
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains("reconnect cancelled"),
            "expected 'reconnect cancelled' error, got: {err_text}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "expected prompt mid-handshake cancel, took {elapsed:?}"
        );
        assert_eq!(
            *status_rx.borrow(),
            SessionState::Terminated {
                reason: String::from("reconnect cancelled"),
            }
        );

        let _ = with_timeout("cancel trigger", cancel_trigger).await;
        let _ = with_timeout("server task", server_task).await.unwrap();
    }
}
