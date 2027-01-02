//! SSH pairing through `perigee-link`.
//!
//! A host opens a short pairing window with [`PairingWindow`]: an SSH listener that accepts one
//! one-time secret and nothing else. A client that knows the host's node key and the secret runs
//! [`pair_with_host`]; the host adds the client's node key to its `trusted_clients` file and the
//! window closes. Both sides use their node's own Ed25519 identity as the SSH key, so the host
//! key a client pins for mutual TLS is the key that signs the SSH handshake.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use perigee_link::LinkError;
use perigee_link::client::{HostPin, LinkClient, OsEnrollmentLink};
use perigee_link::pake::{derive_pake_scalar_bytes, format_host_sas, generate_pairing_code};
use perigee_link::server::LinkServer;
use perigee_link::trust::{
    ActivePakeTicket, MemoryTrustStore, OsEnrollError, PairingHandler, PakeAuthError, TrustStore,
};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::public::Ed25519PublicKey;
use russh::keys::{PrivateKey, PublicKey};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use zeroize::{Zeroize, Zeroizing};

use crate::fsutil::write_private_file;
use crate::identity::{NODE_KEY_LEN, NodeIdentity, node_key_from_hex, node_key_to_hex};
use crate::trust::{TRUSTED_CLIENTS_FILE_NAME, TrustedKeys};

/// Default TCP port of a host's pairing window (one above the QUIC port).
pub const DEFAULT_PAIRING_PORT: u16 = 4434;

/// How long a legacy pairing window stays open when nobody pairs.
pub const DEFAULT_PAIRING_TTL: Duration = Duration::from_secs(600);

/// Default TTL for a 6-digit PAKE pairing ticket.
pub const DEFAULT_PAKE_TTL: Duration = Duration::from_secs(300);

/// Maximum number of failed PAKE attempts before an active ticket is revoked.
pub const MAX_PAKE_FAILED_ATTEMPTS: u32 = 5;

/// Maximum number of failed OS-login attempts within [`OS_LOGIN_LOCKOUT_WINDOW`] before lockout.
pub const MAX_OS_LOGIN_FAILED_ATTEMPTS: u32 = 5;

/// Sliding window for OS-login enrollment rate limiting.
pub const OS_LOGIN_LOCKOUT_WINDOW: Duration = Duration::from_secs(300);

/// Constant delay applied after a failed OS-login enrollment attempt.
pub const OS_LOGIN_FAILURE_DELAY: Duration = Duration::from_millis(500);

/// File name of the cross-process PAKE ticket file inside the host config directory.
pub const PAIRING_TICKET_FILE_NAME: &str = "pairing_ticket.json";

/// The client a pairing window admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedClient {
    pub key: [u8; NODE_KEY_LEN],
    pub label: String,
}

/// The host a client paired with via PAKE or SAS-confirmed OS-login enrollment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedHost {
    pub host_key: [u8; NODE_KEY_LEN],
    pub host_sas: String,
}

/// Deterministic Crockford-style Host Short Authentication String (`XXXX-XXXX-XXXX`)
/// derived from a host's Ed25519 node key.
pub fn host_sas(node_key: &[u8; NODE_KEY_LEN]) -> String {
    format_host_sas(node_key)
}

/// Platform OS credential verifier used by [`HostPairingService`] for OS-login enrollment.
pub trait OsAuthenticator: Send + Sync {
    fn verify(&self, username: &str, password: &str) -> Result<bool>;
}

/// On-disk PAKE ticket record (`pairing_ticket.json`, mode 0600 on Unix).
///
/// Stores only the derived scalar `w_hex` — never the plaintext 6-digit pairing code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PakeTicketRecord {
    pub ticket_id: String,
    pub w_hex: String,
    pub expires_at_unix: u64,
    pub failed_attempts: u32,
    pub max_attempts: u32,
    pub consumed: bool,
    pub paired_client_key_hex: Option<String>,
    pub paired_client_label: Option<String>,
}

impl Zeroize for PakeTicketRecord {
    fn zeroize(&mut self) {
        self.w_hex.zeroize();
    }
}

impl Drop for PakeTicketRecord {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl fmt::Debug for PakeTicketRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PakeTicketRecord")
            .field("ticket_id", &self.ticket_id)
            .field("w_hex", &"<redacted>")
            .field("expires_at_unix", &self.expires_at_unix)
            .field("failed_attempts", &self.failed_attempts)
            .field("max_attempts", &self.max_attempts)
            .field("consumed", &self.consumed)
            .field("paired_client_key_hex", &self.paired_client_key_hex)
            .field("paired_client_label", &self.paired_client_label)
            .finish()
    }
}

/// Result of writing a new PAKE ticket file for an already-running host pairing listener.
pub struct WrittenPakeTicket {
    pub ticket_id: String,
    pub code: Zeroizing<String>,
    pub path: PathBuf,
    pub expires_at_unix: u64,
}

impl fmt::Debug for WrittenPakeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WrittenPakeTicket")
            .field("ticket_id", &self.ticket_id)
            .field("code", &"<redacted>")
            .field("path", &self.path)
            .field("expires_at_unix", &self.expires_at_unix)
            .finish()
    }
}

/// Observed status of a cross-process PAKE ticket file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PakeTicketStatus {
    Pending,
    Consumed(PairedClient),
    LockedOut,
    Expired,
    Missing,
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn generate_ticket_id() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut id = String::with_capacity(32);
    for b in bytes {
        let _ = write!(id, "{b:02x}");
    }
    id
}

fn write_ticket_record(path: &Path, record: &PakeTicketRecord) -> Result<()> {
    let json = Zeroizing::new(
        serde_json::to_vec_pretty(record).context("failed to serialize PAKE ticket record")?,
    );
    write_private_file(path, &json, true)
}

fn read_ticket_record(path: &Path) -> Result<Option<PakeTicketRecord>> {
    match fs::read(path) {
        Ok(bytes) => {
            let bytes = Zeroizing::new(bytes);
            let record: PakeTicketRecord = serde_json::from_slice(&bytes)
                .with_context(|| format!("invalid PAKE ticket file {}", path.display()))?;
            Ok(Some(record))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => {
            Err(err).with_context(|| format!("failed to read PAKE ticket file {}", path.display()))
        }
    }
}

/// Writes a fresh PAKE ticket file (`pairing_ticket.json`, mode 0600 on Unix) into `config_dir`
/// storing only the derived scalar `w_hex`, and returns the 6-digit code to display to the user.
pub fn write_pake_ticket_file(config_dir: &Path, ttl: Duration) -> Result<WrittenPakeTicket> {
    let ticket_id = generate_ticket_id();
    let code = generate_pairing_code();
    let w_bytes = derive_pake_scalar_bytes(&code)
        .map_err(|e| anyhow!("failed to derive PAKE scalar: {e}"))?;
    let ttl_secs = ttl
        .as_secs()
        .saturating_add(u64::from(ttl.subsec_nanos() > 0));
    let expires_at_unix = current_unix_secs().saturating_add(ttl_secs);
    let record = PakeTicketRecord {
        ticket_id: ticket_id.clone(),
        w_hex: node_key_to_hex(&w_bytes),
        expires_at_unix,
        failed_attempts: 0,
        max_attempts: MAX_PAKE_FAILED_ATTEMPTS,
        consumed: false,
        paired_client_key_hex: None,
        paired_client_label: None,
    };
    let path = config_dir.join(PAIRING_TICKET_FILE_NAME);
    write_ticket_record(&path, &record)?;
    Ok(WrittenPakeTicket {
        ticket_id,
        code,
        path,
        expires_at_unix,
    })
}

/// Reads the current status of `ticket_id` from `path`.
pub fn read_pake_ticket_status(path: &Path, ticket_id: &str) -> Result<PakeTicketStatus> {
    let Some(record) = read_ticket_record(path)? else {
        return Ok(PakeTicketStatus::Missing);
    };
    if record.ticket_id != ticket_id {
        return Ok(PakeTicketStatus::Missing);
    }
    if record.consumed {
        let key_hex = record
            .paired_client_key_hex
            .as_deref()
            .ok_or_else(|| anyhow!("consumed PAKE ticket missing paired_client_key_hex"))?;
        let label = record
            .paired_client_label
            .clone()
            .ok_or_else(|| anyhow!("consumed PAKE ticket missing paired_client_label"))?;
        let key = node_key_from_hex(key_hex)?;
        return Ok(PakeTicketStatus::Consumed(PairedClient { key, label }));
    }
    if record.failed_attempts >= record.max_attempts {
        return Ok(PakeTicketStatus::LockedOut);
    }
    if current_unix_secs() >= record.expires_at_unix {
        return Ok(PakeTicketStatus::Expired);
    }
    Ok(PakeTicketStatus::Pending)
}

/// Removes `path` if and only if it still holds `ticket_id`.
pub fn remove_pake_ticket_file(path: &Path, ticket_id: &str) {
    if let Ok(Some(record)) = read_ticket_record(path)
        && record.ticket_id == ticket_id
    {
        let _ = fs::remove_file(path);
    }
}

#[derive(Debug, Default)]
struct OsLoginRateLimiterState {
    global_failures: VecDeque<Instant>,
    per_user_failures: HashMap<String, VecDeque<Instant>>,
}

/// Sliding-window rate limiter tracking global and per-username OS-login failures.
#[derive(Debug)]
pub struct OsLoginRateLimiter {
    max_attempts: usize,
    window: Duration,
    state: Mutex<OsLoginRateLimiterState>,
}

impl Default for OsLoginRateLimiter {
    fn default() -> Self {
        Self::new(MAX_OS_LOGIN_FAILED_ATTEMPTS, OS_LOGIN_LOCKOUT_WINDOW)
    }
}

impl OsLoginRateLimiter {
    /// Creates a rate limiter blocking once `max_attempts` failures occur within `window`.
    pub fn new(max_attempts: u32, window: Duration) -> Self {
        Self {
            max_attempts: max_attempts as usize,
            window,
            state: Mutex::new(OsLoginRateLimiterState::default()),
        }
    }

    /// Returns whether `username` (or the host globally) is currently locked out.
    pub fn is_locked_out(&self, username: &str) -> bool {
        self.is_locked_out_at(username, Instant::now())
    }

    /// Returns whether `username` (or the host globally) is locked out at timestamp `now`.
    pub fn is_locked_out_at(&self, username: &str, now: Instant) -> bool {
        let mut state = lock(&self.state);
        Self::prune_state(&mut state, self.window, now);
        if state.global_failures.len() >= self.max_attempts {
            return true;
        }
        state
            .per_user_failures
            .get(username)
            .is_some_and(|failures| failures.len() >= self.max_attempts)
    }

    /// Records a failed OS-login attempt for `username` at the current time.
    pub fn record_failure(&self, username: &str) {
        self.record_failure_at(username, Instant::now());
    }

    /// Records a failed OS-login attempt for `username` at timestamp `now`.
    pub fn record_failure_at(&self, username: &str, now: Instant) {
        let mut state = lock(&self.state);
        Self::prune_state(&mut state, self.window, now);
        state.global_failures.push_back(now);
        state
            .per_user_failures
            .entry(username.to_string())
            .or_default()
            .push_back(now);
    }

    /// Clears per-username failure history after a successful OS-login enrollment.
    pub fn record_success(&self, username: &str) {
        let mut state = lock(&self.state);
        state.per_user_failures.remove(username);
    }

    fn prune_deque(deque: &mut VecDeque<Instant>, window: Duration, now: Instant) {
        while let Some(&oldest) = deque.front() {
            if now.saturating_duration_since(oldest) >= window {
                deque.pop_front();
            } else {
                break;
            }
        }
    }

    fn prune_state(state: &mut OsLoginRateLimiterState, window: Duration, now: Instant) {
        Self::prune_deque(&mut state.global_failures, window, now);
        state.per_user_failures.retain(|_, failures| {
            Self::prune_deque(failures, window, now);
            !failures.is_empty()
        });
    }
}

struct InMemoryPakeTicket {
    ticket_id: String,
    w_bytes: Zeroizing<[u8; 32]>,
    expires_at: Instant,
    failed_attempts: u32,
    max_attempts: u32,
    consumed: bool,
}

/// Host-side zero-hex pairing service supporting 6-digit SPAKE2-Ed25519 PAKE tickets
/// (in-memory or via `<config_dir>/pairing_ticket.json`) and rate-limited OS-login enrollment.
pub struct HostPairingService {
    host_key: PrivateKey,
    trusted: TrustedKeys,
    ticket_path: Option<PathBuf>,
    os_auth: Option<Arc<dyn OsAuthenticator>>,
    os_rate_limiter: OsLoginRateLimiter,
    os_failure_delay: Duration,
    in_memory_ticket: Mutex<Option<InMemoryPakeTicket>>,
    last_paired_client: Mutex<Option<PairedClient>>,
    paired_notify: Notify,
}

impl HostPairingService {
    /// Creates a new [`HostPairingService`] backed by `<config_dir>/trusted_clients` and
    /// `<config_dir>/pairing_ticket.json`.
    pub fn new(
        identity: &NodeIdentity,
        config_dir: PathBuf,
        os_auth: Option<Arc<dyn OsAuthenticator>>,
    ) -> Result<Self> {
        let trusted_path = config_dir.join(TRUSTED_CLIENTS_FILE_NAME);
        let ticket_path = Some(config_dir.join(PAIRING_TICKET_FILE_NAME));
        Self::with_paths(identity, trusted_path, ticket_path, os_auth)
    }

    fn with_paths(
        identity: &NodeIdentity,
        trusted_clients_path: PathBuf,
        ticket_path: Option<PathBuf>,
        os_auth: Option<Arc<dyn OsAuthenticator>>,
    ) -> Result<Self> {
        let host_key = ssh_private_key(identity)?;
        let trusted = TrustedKeys::load(trusted_clients_path)?;
        Ok(Self {
            host_key,
            trusted,
            ticket_path,
            os_auth,
            os_rate_limiter: OsLoginRateLimiter::default(),
            os_failure_delay: OS_LOGIN_FAILURE_DELAY,
            in_memory_ticket: Mutex::new(None),
            last_paired_client: Mutex::new(None),
            paired_notify: Notify::new(),
        })
    }

    /// Generates and installs a fresh in-memory 6-digit PAKE ticket valid for `ttl`.
    pub fn set_in_memory_ticket(&self, ttl: Duration) -> Result<Zeroizing<String>> {
        let code = generate_pairing_code();
        let w_bytes = derive_pake_scalar_bytes(&code)
            .map_err(|e| anyhow!("failed to derive PAKE scalar: {e}"))?;
        let ticket = InMemoryPakeTicket {
            ticket_id: generate_ticket_id(),
            w_bytes,
            expires_at: Instant::now() + ttl,
            failed_attempts: 0,
            max_attempts: MAX_PAKE_FAILED_ATTEMPTS,
            consumed: false,
        };
        *lock(&self.in_memory_ticket) = Some(ticket);
        Ok(code)
    }

    /// Takes the most recently paired client, if any.
    pub fn take_last_paired_client(&self) -> Option<PairedClient> {
        lock(&self.last_paired_client).take()
    }

    /// Serves PAKE pairing and OS-login enrollment on `listener` in `pairing_only` mode
    /// (without binding a QUIC data plane).
    pub async fn serve_on(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let host_key = self.host_key.clone();
        LinkServer::builder()
            .pairing_only(true)
            .host_key(host_key)
            .trust(Arc::new(MemoryTrustStore::new()))
            .pairing_handler(self)
            .serve_on(listener)
            .await
            .map_err(|e| anyhow!("pairing service failed: {e}"))
    }
}

impl PairingHandler for HostPairingService {
    fn active_pake_ticket(&self) -> Result<ActivePakeTicket, PakeAuthError> {
        let guard = lock(&self.in_memory_ticket);
        if let Some(ref ticket) = *guard {
            if ticket.consumed {
                return Err(PakeAuthError::NoActiveTicket);
            }
            if ticket.failed_attempts >= ticket.max_attempts {
                return Err(PakeAuthError::RateLimited);
            }
            if Instant::now() >= ticket.expires_at {
                return Err(PakeAuthError::NoActiveTicket);
            }
            return Ok(ActivePakeTicket {
                ticket_id: ticket.ticket_id.clone(),
                w_bytes: ticket.w_bytes.clone(),
            });
        }

        let Some(ref path) = self.ticket_path else {
            return Err(PakeAuthError::NoActiveTicket);
        };
        let record = read_ticket_record(path)
            .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?
            .ok_or(PakeAuthError::NoActiveTicket)?;
        if record.consumed {
            return Err(PakeAuthError::NoActiveTicket);
        }
        if record.failed_attempts >= record.max_attempts {
            return Err(PakeAuthError::RateLimited);
        }
        if current_unix_secs() >= record.expires_at_unix {
            return Err(PakeAuthError::NoActiveTicket);
        }
        let w_bytes = Zeroizing::new(
            node_key_from_hex(&record.w_hex)
                .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?,
        );
        Ok(ActivePakeTicket {
            ticket_id: record.ticket_id.clone(),
            w_bytes,
        })
    }

    fn record_pake_failure(&self, ticket_id: &str) {
        let mut guard = lock(&self.in_memory_ticket);
        if let Some(ref mut ticket) = *guard {
            if ticket.ticket_id == ticket_id && !ticket.consumed {
                ticket.failed_attempts = ticket.failed_attempts.saturating_add(1);
            }
            return;
        }

        let Some(ref path) = self.ticket_path else {
            return;
        };
        if let Ok(Some(mut record)) = read_ticket_record(path)
            && record.ticket_id == ticket_id
            && !record.consumed
        {
            record.failed_attempts = record.failed_attempts.saturating_add(1);
            let _ = write_ticket_record(path, &record);
        }
    }

    fn consume_pake_and_trust(
        &self,
        ticket_id: &str,
        client_key: &PublicKey,
        label: &str,
    ) -> Result<(), PakeAuthError> {
        let client_ed25519 = client_key
            .key_data()
            .ed25519()
            .map(|k| k.0)
            .ok_or(PakeAuthError::InvalidProof)?;

        let mut guard = lock(&self.in_memory_ticket);
        if let Some(ref mut ticket) = *guard {
            if ticket.ticket_id != ticket_id
                || ticket.consumed
                || Instant::now() >= ticket.expires_at
            {
                return Err(PakeAuthError::NoActiveTicket);
            }
            if ticket.failed_attempts >= ticket.max_attempts {
                return Err(PakeAuthError::RateLimited);
            }
            self.trusted
                .reload_and_add(client_ed25519, label)
                .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?;
            ticket.consumed = true;
        } else {
            let Some(ref path) = self.ticket_path else {
                return Err(PakeAuthError::NoActiveTicket);
            };
            let mut record = read_ticket_record(path)
                .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?
                .ok_or(PakeAuthError::NoActiveTicket)?;
            if record.ticket_id != ticket_id
                || record.consumed
                || current_unix_secs() >= record.expires_at_unix
            {
                return Err(PakeAuthError::NoActiveTicket);
            }
            if record.failed_attempts >= record.max_attempts {
                return Err(PakeAuthError::RateLimited);
            }
            self.trusted
                .reload_and_add(client_ed25519, label)
                .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?;
            record.consumed = true;
            record.paired_client_key_hex = Some(node_key_to_hex(&client_ed25519));
            record.paired_client_label = Some(label.to_string());
            write_ticket_record(path, &record)
                .map_err(|e| PakeAuthError::Storage(format!("{e:#}")))?;
        }

        *lock(&self.last_paired_client) = Some(PairedClient {
            key: client_ed25519,
            label: label.to_string(),
        });
        self.paired_notify.notify_one();
        Ok(())
    }

    fn enroll_os_login(
        &self,
        username: &str,
        password: &str,
        client_key: &PublicKey,
        label: &str,
    ) -> Result<(), OsEnrollError> {
        let Some(auth) = self.os_auth.as_ref() else {
            return Err(OsEnrollError::Disabled);
        };
        if self.os_rate_limiter.is_locked_out(username) {
            return Err(OsEnrollError::RateLimited);
        }
        let client_ed25519 = client_key
            .key_data()
            .ed25519()
            .map(|k| k.0)
            .ok_or(OsEnrollError::InvalidCredentials)?;

        match auth.verify(username, password) {
            Ok(true) => {
                self.trusted
                    .reload_and_add(client_ed25519, label)
                    .map_err(|e| OsEnrollError::Storage(format!("{e:#}")))?;
                self.os_rate_limiter.record_success(username);
                *lock(&self.last_paired_client) = Some(PairedClient {
                    key: client_ed25519,
                    label: label.to_string(),
                });
                self.paired_notify.notify_one();
                Ok(())
            }
            Ok(false) => {
                self.os_rate_limiter.record_failure(username);
                std::thread::sleep(self.os_failure_delay);
                Err(OsEnrollError::InvalidCredentials)
            }
            Err(e) => {
                self.os_rate_limiter.record_failure(username);
                std::thread::sleep(self.os_failure_delay);
                Err(OsEnrollError::Storage(format!("{e:#}")))
            }
        }
    }
}

/// Standalone host PAKE pairing window admitting one client holding a 6-digit pairing code.
pub struct PakePairingWindow {
    listener: TcpListener,
    service: Arc<HostPairingService>,
    code: Zeroizing<String>,
    host_pubkey: [u8; NODE_KEY_LEN],
    ttl: Duration,
}

impl PakePairingWindow {
    /// Binds a PAKE pairing listener on `addr` and issues a 6-digit code valid for `ttl`.
    pub async fn bind(
        identity: &NodeIdentity,
        trusted_clients_path: PathBuf,
        addr: SocketAddr,
        ttl: Duration,
    ) -> Result<Self> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("failed to bind PAKE pairing listener on {addr}"))?;
        let service = Arc::new(HostPairingService::with_paths(
            identity,
            trusted_clients_path,
            None,
            None,
        )?);
        let code = service.set_in_memory_ticket(ttl)?;
        Ok(Self {
            listener,
            service,
            code,
            host_pubkey: identity.public_key(),
            ttl,
        })
    }

    /// The 6-digit pairing code formatted as `"XXX-XXX"`.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The host's Short Authentication String (`"XXXX-XXXX-XXXX"`).
    pub fn host_sas(&self) -> String {
        host_sas(&self.host_pubkey)
    }

    /// The bound TCP address (useful when binding port 0 in tests).
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// Serves the PAKE window until one client pairs (`Ok(Some(..))`), the TTL expires
    /// (`Ok(None)`), or the listener fails.
    pub async fn run(self) -> Result<Option<PairedClient>> {
        let service = Arc::clone(&self.service);
        let server = self.service.serve_on(self.listener);
        tokio::select! {
            result = server => {
                result?;
                bail!("PAKE pairing listener stopped unexpectedly")
            }
            () = service.paired_notify.notified() => Ok(service.take_last_paired_client()),
            () = tokio::time::sleep(self.ttl) => Ok(None),
        }
    }
}

/// Pairs this client with a host at `addr` using a 6-digit SPAKE2-Ed25519 code without
/// pre-known hex host keys.
pub async fn pair_with_code(
    identity: &NodeIdentity,
    addr: SocketAddr,
    code: &str,
    label: &str,
) -> Result<PairedHost> {
    let key = ssh_private_key(identity)?;
    let host_pk = LinkClient::pair_pake(addr, code, &key, label)
        .await
        .map_err(|e| anyhow!("PAKE pairing with {addr} failed: {e}"))?;
    let host_key = host_pk
        .key_data()
        .ed25519()
        .map(|k| k.0)
        .ok_or_else(|| anyhow!("host at {addr} presented a non-Ed25519 key"))?;
    Ok(PairedHost {
        host_key,
        host_sas: host_sas(&host_key),
    })
}

/// Live SSH session held across SAS confirmation before sending OS credentials (zero TOCTOU).
pub struct OsEnrollmentSession {
    link: OsEnrollmentLink,
    host_key: [u8; NODE_KEY_LEN],
    host_sas: String,
}

impl OsEnrollmentSession {
    /// The host's 32-byte Ed25519 node key observed during the SSH handshake.
    pub fn host_key(&self) -> [u8; NODE_KEY_LEN] {
        self.host_key
    }

    /// The host's Short Authentication String (`"XXXX-XXXX-XXXX"`) for user verification.
    pub fn host_sas(&self) -> String {
        self.host_sas.clone()
    }

    /// Completes OS-login enrollment over the already-open SSH channel after SAS confirmation.
    pub async fn complete(
        self,
        identity: &NodeIdentity,
        username: &str,
        password: &str,
        label: &str,
    ) -> Result<PairedHost> {
        let key = ssh_private_key(identity)?;
        let host_pk = self
            .link
            .complete(username, password, &key, label)
            .await
            .map_err(|e| anyhow!("OS-login enrollment failed: {e}"))?;
        let returned_key = host_pk
            .key_data()
            .ed25519()
            .map(|k| k.0)
            .ok_or_else(|| anyhow!("host presented a non-Ed25519 key during OS enrollment"))?;
        if returned_key != self.host_key {
            bail!("host key mismatch during OS-login enrollment completion");
        }
        Ok(PairedHost {
            host_key: self.host_key,
            host_sas: self.host_sas,
        })
    }
}

/// Connects to a host's pairing listener for 2-stage SAS-confirmed OS-login enrollment
/// without transmitting any credentials yet.
pub async fn begin_os_enrollment(addr: SocketAddr) -> Result<OsEnrollmentSession> {
    let link = LinkClient::begin_os_enrollment(addr)
        .await
        .map_err(|e| anyhow!("failed to begin OS-login enrollment with {addr}: {e}"))?;
    let host_key = link.server_ed25519_bytes();
    let host_sas = link.host_sas();
    Ok(OsEnrollmentSession {
        link,
        host_key,
        host_sas,
    })
}

/// This node's identity as an SSH private key (the same Ed25519 key).
pub fn ssh_private_key(identity: &NodeIdentity) -> Result<PrivateKey> {
    let seed = identity.ed25519_seed()?;
    let keypair = Ed25519Keypair::from_seed(&seed);
    if keypair.public.0 != identity.public_key() {
        bail!("node identity seed does not match its public key");
    }
    Ok(PrivateKey::from(keypair))
}

/// A node key as an SSH public key.
pub fn ssh_public_key(node_key: &[u8; NODE_KEY_LEN]) -> PublicKey {
    PublicKey::from(Ed25519PublicKey(*node_key))
}

/// The `perigee-link` host pin (SHA-256 of the SSH public key) for a host node key.
pub fn host_pin(node_key: &[u8; NODE_KEY_LEN]) -> HostPin {
    HostPin::of(&ssh_public_key(node_key))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Pairing-only trust store: accepts one live secret, never admits a key to a full SSH session,
/// and writes the paired client into the host's `trusted_clients` file.
struct PairingTrustStore {
    trusted: TrustedKeys,
    ttl: Duration,
    secret: Mutex<Option<(String, Instant)>>,
    outcome: Mutex<Option<Result<PairedClient, String>>>,
    done: Notify,
}

impl TrustStore for PairingTrustStore {
    fn is_trusted(&self, _key: &PublicKey) -> bool {
        false
    }

    fn add(&self, key: &PublicKey, label: &str) {
        let outcome = match key.key_data().ed25519() {
            Some(ed25519) => self
                .trusted
                .add(ed25519.0, label)
                .map(|()| PairedClient {
                    key: ed25519.0,
                    label: label.to_string(),
                })
                .map_err(|e| format!("{e:#}")),
            None => Err("the pairing client's key is not Ed25519".to_string()),
        };
        *lock(&self.outcome) = Some(outcome);
        self.done.notify_one();
    }

    fn issue_pair_secret(&self) -> String {
        let bytes: [u8; 16] = rand::random();
        let mut secret = String::with_capacity(32);
        for b in bytes {
            let _ = write!(secret, "{b:02x}");
        }
        *lock(&self.secret) = Some((secret.clone(), Instant::now() + self.ttl));
        secret
    }

    fn consume_pair_secret(&self, secret: &str) -> bool {
        let mut slot = lock(&self.secret);
        let valid = matches!(
            slot.as_ref(),
            Some((expected, expiry))
                if Instant::now() < *expiry
                    && constant_time_eq(expected.as_bytes(), secret.as_bytes())
        );
        if valid {
            *slot = None;
        }
        valid
    }
}

/// A host's open pairing window: an SSH listener that admits one client holding the secret.
pub struct PairingWindow {
    listener: TcpListener,
    host_key: PrivateKey,
    store: Arc<PairingTrustStore>,
    secret: String,
    ttl: Duration,
}

impl PairingWindow {
    /// Binds the pairing listener on `addr` and issues a one-time secret valid for `ttl`. A
    /// paired client is written to `trusted_clients_path`.
    pub async fn bind(
        identity: &NodeIdentity,
        trusted_clients_path: PathBuf,
        addr: SocketAddr,
        ttl: Duration,
    ) -> Result<Self> {
        let host_key = ssh_private_key(identity)?;
        let trusted = TrustedKeys::load(trusted_clients_path)?;
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("failed to bind pairing listener on {addr}"))?;
        let store = Arc::new(PairingTrustStore {
            trusted,
            ttl,
            secret: Mutex::new(None),
            outcome: Mutex::new(None),
            done: Notify::new(),
        });
        let secret = store.issue_pair_secret();
        Ok(Self {
            listener,
            host_key,
            store,
            secret,
            ttl,
        })
    }

    /// The one-time secret the client must present.
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// The bound TCP address (useful when binding port 0 in tests).
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// Serves the window until one client pairs (`Ok(Some(..))`), the secret expires
    /// (`Ok(None)`), or the listener fails. The listener closes when this returns.
    pub async fn run(self) -> Result<Option<PairedClient>> {
        let store = self.store.clone();
        let server = LinkServer::builder()
            .host_key(self.host_key)
            .trust(store.clone())
            .serve_on(self.listener);
        tokio::select! {
            result = server => {
                result.map_err(|e| anyhow!("pairing listener failed: {e}"))?;
                bail!("pairing listener stopped unexpectedly")
            }
            () = store.done.notified() => match lock(&store.outcome).take() {
                Some(Ok(client)) => Ok(Some(client)),
                Some(Err(message)) => bail!("pairing failed: {message}"),
                None => bail!("pairing finished without an outcome"),
            },
            () = tokio::time::sleep(self.ttl) => Ok(None),
        }
    }
}

/// Pairs this node with the host's pairing window at `addr`: checks the host proves it holds
/// `host_key`, presents `secret`, and asks the host to trust this node under `label`.
pub async fn pair_with_host(
    identity: &NodeIdentity,
    addr: SocketAddr,
    host_key: &[u8; NODE_KEY_LEN],
    secret: &str,
    label: &str,
) -> Result<()> {
    let key = ssh_private_key(identity)?;
    match LinkClient::pair(addr, host_pin(host_key), secret.trim(), &key, label).await {
        Ok(()) => Ok(()),
        Err(LinkError::HostKeyMismatch) => bail!(
            "the host at {addr} did not prove it holds the expected host key; check the key `perigee-host identity` prints"
        ),
        Err(e) => Err(anyhow!("pairing with {addr} failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::TRUSTED_CLIENTS_FILE_NAME;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("perigee-pairing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_ssh_key_is_the_node_key() {
        let identity = NodeIdentity::generate().unwrap();
        let key = ssh_private_key(&identity).unwrap();
        assert_eq!(
            key.public_key().key_data(),
            ssh_public_key(&identity.public_key()).key_data()
        );
    }

    #[tokio::test]
    async fn test_pairing_adds_client_to_trusted_clients() {
        let dir = temp_dir("ok");
        let host = NodeIdentity::generate().unwrap();
        let client = NodeIdentity::generate().unwrap();
        let path = dir.join(TRUSTED_CLIENTS_FILE_NAME);
        let window = PairingWindow::bind(
            &host,
            path.clone(),
            "127.0.0.1:0".parse().unwrap(),
            Duration::from_secs(30),
        )
        .await
        .unwrap();
        let addr = window.local_addr().unwrap();
        let secret = window.secret().to_string();
        let host_key = host.public_key();
        let (paired, client_result) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                window.run(),
                pair_with_host(&client, addr, &host_key, &secret, "testuser-laptop"),
            )
        })
        .await
        .expect("pairing timed out");
        client_result.unwrap();
        assert_eq!(
            paired.unwrap(),
            Some(PairedClient {
                key: client.public_key(),
                label: "testuser-laptop".to_string(),
            })
        );
        assert!(
            TrustedKeys::load(path)
                .unwrap()
                .contains(&client.public_key())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_pairing_rejects_wrong_secret_and_wrong_host_key() {
        let dir = temp_dir("reject");
        let host = NodeIdentity::generate().unwrap();
        let client = NodeIdentity::generate().unwrap();
        let impostor = NodeIdentity::generate().unwrap();
        let path = dir.join(TRUSTED_CLIENTS_FILE_NAME);
        let window = PairingWindow::bind(
            &host,
            path.clone(),
            "127.0.0.1:0".parse().unwrap(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let addr = window.local_addr().unwrap();
        let secret = window.secret().to_string();
        let host_key = host.public_key();
        let impostor_key = impostor.public_key();
        let (outcome, wrong_secret, wrong_host) = tokio::join!(
            window.run(),
            pair_with_host(
                &client,
                addr,
                &host_key,
                "00000000000000000000000000000000",
                "testuser-a",
            ),
            pair_with_host(&client, addr, &impostor_key, &secret, "testuser-b"),
        );
        assert!(wrong_secret.is_err());
        let err = wrong_host.unwrap_err();
        assert!(format!("{err:#}").contains("did not prove"), "got: {err:#}");
        assert_eq!(outcome.unwrap(), None);
        assert!(!path.exists() || TrustedKeys::load(path).unwrap().entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_pake_pairing_window_lockout_and_ticket_file_handoff() {
        let dir = temp_dir("pake-window-and-ticket");
        let host = NodeIdentity::generate().unwrap();
        let client = NodeIdentity::generate().unwrap();

        // (a) PakePairingWindow + pair_with_code mutually pin Ed25519 keys with zero hex keys.
        let trusted_path_a = dir.join("window_ok").join(TRUSTED_CLIENTS_FILE_NAME);
        let window = PakePairingWindow::bind(
            &host,
            trusted_path_a.clone(),
            "127.0.0.1:0".parse().unwrap(),
            Duration::from_secs(30),
        )
        .await
        .unwrap();
        let addr = window.local_addr().unwrap();
        let code = window.code().to_string();
        let expected_sas = host_sas(&host.public_key());
        assert_eq!(window.host_sas(), expected_sas);

        let (paired_client, paired_host) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                window.run(),
                pair_with_code(&client, addr, &code, "testuser-laptop"),
            )
        })
        .await
        .expect("PAKE pairing timed out");

        let paired_host = paired_host.unwrap();
        assert_eq!(paired_host.host_key, host.public_key());
        assert_eq!(paired_host.host_sas, expected_sas);
        assert_eq!(
            paired_client.unwrap(),
            Some(PairedClient {
                key: client.public_key(),
                label: "testuser-laptop".to_string(),
            })
        );
        assert!(
            TrustedKeys::load(trusted_path_a)
                .unwrap()
                .contains(&client.public_key())
        );

        // (b) MAX_PAKE_FAILED_ATTEMPTS wrong-code attempts revoke the ticket so even the correct
        // code is rejected afterwards.
        let trusted_path_b = dir.join("window_lockout").join(TRUSTED_CLIENTS_FILE_NAME);
        let lockout_window = PakePairingWindow::bind(
            &host,
            trusted_path_b.clone(),
            "127.0.0.1:0".parse().unwrap(),
            Duration::from_secs(15),
        )
        .await
        .unwrap();
        let lockout_addr = lockout_window.local_addr().unwrap();
        let valid_code = lockout_window.code().to_string();
        let wrong_code = if valid_code == "000-000" {
            "999-999"
        } else {
            "000-000"
        };

        let server_task = tokio::spawn(lockout_window.run());
        for attempt in 0..MAX_PAKE_FAILED_ATTEMPTS {
            let err = pair_with_code(&client, lockout_addr, wrong_code, "testuser-bad")
                .await
                .unwrap_err();
            assert!(
                !format!("{err:#}").contains("rate_limited"),
                "attempt {attempt} should fail auth before lockout, got: {err:#}"
            );
            // Allow the server EOF handler to finish recording the abandoned PAKE attempt.
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let locked_err = pair_with_code(&client, lockout_addr, &valid_code, "testuser-after")
            .await
            .unwrap_err();
        assert!(
            format!("{locked_err:#}").contains("rate_limited"),
            "expected rate_limited after {MAX_PAKE_FAILED_ATTEMPTS} failures, got: {locked_err:#}"
        );
        server_task.abort();
        assert!(
            !trusted_path_b.exists()
                || TrustedKeys::load(trusted_path_b)
                    .unwrap()
                    .entries()
                    .is_empty()
        );

        // (c) write_pake_ticket_file writes w_hex with zero plaintext 6-digit code in the JSON
        // file, and HostPairingService consumes the ticket file and reports Consumed.
        let service_dir = dir.join("ticket_handoff");
        let ticket = write_pake_ticket_file(&service_dir, DEFAULT_PAKE_TTL).unwrap();
        let raw_json = fs::read_to_string(&ticket.path).unwrap();
        let normalized_code = ticket.code.replace('-', "");
        assert!(
            !raw_json.contains(ticket.code.as_str()) && !raw_json.contains(&normalized_code),
            "pairing_ticket.json must never contain the plaintext 6-digit code"
        );
        assert!(raw_json.contains("\"w_hex\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&ticket.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            read_pake_ticket_status(&ticket.path, &ticket.ticket_id).unwrap(),
            PakeTicketStatus::Pending
        );

        let service = Arc::new(HostPairingService::new(&host, service_dir.clone(), None).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service_addr = listener.local_addr().unwrap();
        let service_task = tokio::spawn(Arc::clone(&service).serve_on(listener));

        let paired_via_file =
            pair_with_code(&client, service_addr, &ticket.code, "testuser-desktop")
                .await
                .unwrap();
        assert_eq!(paired_via_file.host_key, host.public_key());
        assert_eq!(paired_via_file.host_sas, expected_sas);

        let expected_client = PairedClient {
            key: client.public_key(),
            label: "testuser-desktop".to_string(),
        };
        assert_eq!(
            read_pake_ticket_status(&ticket.path, &ticket.ticket_id).unwrap(),
            PakeTicketStatus::Consumed(expected_client.clone())
        );
        assert_eq!(service.take_last_paired_client(), Some(expected_client));
        assert!(
            TrustedKeys::load(service_dir.join(TRUSTED_CLIENTS_FILE_NAME))
                .unwrap()
                .contains(&client.public_key())
        );

        remove_pake_ticket_file(&ticket.path, &ticket.ticket_id);
        assert_eq!(
            read_pake_ticket_status(&ticket.path, &ticket.ticket_id).unwrap(),
            PakeTicketStatus::Missing
        );

        service_task.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    struct MockOsAuthenticator {
        expected_user: String,
        expected_pass: String,
    }

    impl OsAuthenticator for MockOsAuthenticator {
        fn verify(&self, username: &str, password: &str) -> Result<bool> {
            Ok(username == self.expected_user && password == self.expected_pass)
        }
    }

    #[tokio::test]
    async fn test_os_enrollment_session_sas_and_rate_limit_lockout() {
        let dir = temp_dir("os-enroll");
        let host = NodeIdentity::generate().unwrap();
        let client = NodeIdentity::generate().unwrap();
        let mock_auth: Arc<dyn OsAuthenticator> = Arc::new(MockOsAuthenticator {
            expected_user: "testuser".to_string(),
            expected_pass: "correct-test-pass".to_string(),
        });

        let mut service = HostPairingService::new(&host, dir.clone(), Some(mock_auth)).unwrap();
        // Keep test fast while still exercising the failure-delay code path.
        service.os_failure_delay = Duration::from_millis(10);
        let service = Arc::new(service);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(Arc::clone(&service).serve_on(listener));

        // 1. Valid credentials enroll after verifying matching host_sas().
        let session = begin_os_enrollment(addr).await.unwrap();
        assert_eq!(session.host_key(), host.public_key());
        assert_eq!(session.host_sas(), host_sas(&host.public_key()));

        let paired = session
            .complete(&client, "testuser", "correct-test-pass", "testuser-os")
            .await
            .unwrap();
        assert_eq!(paired.host_key, host.public_key());
        assert_eq!(paired.host_sas, host_sas(&host.public_key()));
        assert!(
            TrustedKeys::load(dir.join(TRUSTED_CLIENTS_FILE_NAME))
                .unwrap()
                .contains(&client.public_key())
        );

        // 2. MAX_OS_LOGIN_FAILED_ATTEMPTS wrong passwords trigger rate_limited lockout.
        for attempt in 0..MAX_OS_LOGIN_FAILED_ATTEMPTS {
            let bad_session = begin_os_enrollment(addr).await.unwrap();
            let err = bad_session
                .complete(&client, "testuser", "wrong-pass", "testuser-bad")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("auth_failed"),
                "attempt {attempt} expected auth_failed, got: {err:#}"
            );
        }

        let locked_session = begin_os_enrollment(addr).await.unwrap();
        let locked_err = locked_session
            .complete(&client, "testuser", "correct-test-pass", "testuser-locked")
            .await
            .unwrap_err();
        assert!(
            format!("{locked_err:#}").contains("rate_limited"),
            "expected rate_limited after {MAX_OS_LOGIN_FAILED_ATTEMPTS} failures, got: {locked_err:#}"
        );

        // 3. Verify OsLoginRateLimiter sliding window expiry directly with injectable clock.
        let limiter = OsLoginRateLimiter::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        limiter.record_failure_at("testuser", t0);
        assert!(!limiter.is_locked_out_at("testuser", t0));
        limiter.record_failure_at("testuser", t0 + Duration::from_secs(10));
        assert!(limiter.is_locked_out_at("testuser", t0 + Duration::from_secs(10)));
        assert!(!limiter.is_locked_out_at("testuser", t0 + Duration::from_secs(61)));

        server_task.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
