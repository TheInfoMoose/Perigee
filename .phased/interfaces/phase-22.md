# Phase 22 Authoritative Interface Reference

**Phase goal:** Close Phase 21b's medium regression (`BUG-0147`) and deliver seamless zero-hex-key pairing (6-digit RFC 9382 SPAKE2-Ed25519 PAKE + SAS-confirmed OS-login enrollment over `perigee-link`), unified host vs. client config-dir resolution (D6), embedded host pairing listener with live `TrustFileAuthorizer` reload, and redesigned zero-hex `perigee pair` / `perigee-host pair` / `perigee-tui` UX (closing `BUG-0121`) while keeping mutual Ed25519 TLS as the sole long-lived session credential and staying in Nebulous stage `production`.
**Scope:** `perigee_client`, `perigee_link`, `perigee_net`, `perigee_host`, `packaging`, `perigee_cli`, `perigee_tui` (zero new external crate downloads; zero COSMIC libraries; zero `bincode`).

---

## §1 `perigee-client` Software Fallback Probe Contract (`BUG-0147`)

Applies to `crates/perigee-client/src/decode.rs`:

1. **Probe outcome distinction:**
   - Software-fallback probing (`try_software_fallback_probe`) MUST distinguish whether the fresh software decoder successfully decoded **`current_frame`** vs **`cached_keyframe`** (an earlier buffered initial keyframe).
   - Represent the probe outcome explicitly (e.g., private enum `SoftwareFallbackProbeOutcome { DecodedCurrent(DecodedFrameSurface), SwitchedViaCachedKeyframe }` or equivalent private helper return type).
2. **Return behavior on fallback:**
   - When `current_frame` itself decodes on the new software decoder: tear down the hardware pipeline, install `*self = sw_decoder` (`has_decoded_frame = true`, `buffering.on_frame_decoded()`, `pending_initial_keyframe = None`), and return `Ok(Some(surface))` (in `decode_optional`) or `Ok(surface)` (in `decode`).
   - When `cached_keyframe` decodes on the new software decoder (always true when `!current_frame.is_keyframe`, and also if `current_frame.is_keyframe` was corrupt while `cached_keyframe` succeeded):
     - **Keep the switched software decoder sticky:** tear down the hardware pipeline and install `*self = sw_decoder` with `has_decoded_frame = true`, `buffering.on_frame_decoded()`, and `pending_initial_keyframe = None`.
     - **Return `Err(...)`** from `decode_optional` (in both the `TearDownAndFallbackToSoftware` stall-overflow branch and the `Err(DecodeError::Pipeline(_))` branch) and from `decode` so `ClientSessionPipeline::demux_loop` (`session.rs:556-606`) emits `ControlMessage::LossReport { missing_frames: vec![frame_idx] }` instead of `FrameAck`, prompting an immediate host IDR rather than decoding subsequent P-frames against a desynchronized DPB.
   - When neither candidate decodes on software: preserve the existing hardware decoder element (`active_element_name` unchanged), reset/tear down per existing `BUG-0145` behavior, and return `Err(...)`.

---

## §2 Planned Dependency Promotion & Offline Lockfile Sync

Applies to `Cargo.toml`, `Cargo.lock`, `crates/perigee-link/Cargo.toml`, `crates/perigee-net/Cargo.toml`, `crates/perigee-host/Cargo.toml`, `crates/perigee-cli/Cargo.toml`:

1. **Zero new external crates:** `curve25519-dalek` (`5.1.0`) and `subtle` (`2.6.1`) are already resolved in `Cargo.lock` (transitive via `russh` / `ed25519-dalek`). Promote them to `[workspace.dependencies]` in root `Cargo.toml`:
   - `curve25519-dalek = "5.1.0"`
   - `subtle = "2.6.1"`
2. **Crate manifest additions (workspace-inherited only):**
   - `crates/perigee-link/Cargo.toml`: add `curve25519-dalek.workspace = true`, `subtle.workspace = true`, `zeroize.workspace = true`.
   - `crates/perigee-net/Cargo.toml`: add `serde = { workspace = true }`, `serde_json = { workspace = true }`.
   - `crates/perigee-host/Cargo.toml`: add `zeroize.workspace = true`.
   - `crates/perigee-cli/Cargo.toml`: add `crossterm.workspace = true`, `zeroize.workspace = true`.
3. **Offline lockfile sync & audit hygiene:** Update `Cargo.lock` edges offline (`cargo metadata --offline` / `cargo check --offline`), confirm zero new external `[[package]]` entries were added to `Cargo.lock`, and re-verify the full workspace passes `--locked`.

---

## §3 `perigee-link` SPAKE2-Ed25519 PAKE, Host SAS & Control Protocol

### §3.1 `crates/perigee-link/src/pake.rs` (NEW, exported as `pub mod pake;` in `lib.rs`)

- **Constants:**
  - `pub const PAKE_CODE_DIGITS: usize = 6;`
  - `pub const PAKE_DOMAIN: &[u8] = b"perigee-pair-pake-v1";`
  - `pub const HOST_SAS_DOMAIN: &[u8] = b"perigee-host-sas-v1";`
  - RFC 9382 Appendix B `edwards25519` compressed generator constants (exact bytes):
    - `M`: `d048032c6ea0b6d697ddc2e86bda85a33adac920f1bf18e1b0c6d166a5cecdaf`
    - `N`: `d3bfb518f44f3430f29d0c92af503865a1ed3281dc69b35dd868ba85f886c4ab`
- **6-digit code & scalar helpers:**
  - `pub fn normalize_pairing_code(raw: &str) -> Result<Zeroizing<String>, LinkError>` — strips ASCII whitespace and `'-'`, requires exactly 6 ASCII digits (`'0'..='9'`), returns normalized 6-digit string or `LinkError::Protocol`.
  - `pub fn format_pairing_code(digits: &str) -> Result<String, LinkError>` — normalizes and formats as `"XXX-XXX"`.
  - `pub fn generate_pairing_code() -> Zeroizing<String>` — uniform 6-digit code (`000-000`..`999-999`, formatted `"XXX-XXX"`) using rejection sampling from OS CSPRNG (`rand::random::<u32>()`, no modulo bias).
  - `pub fn derive_pake_scalar_bytes(code: &str) -> Result<Zeroizing<[u8; 32]>, LinkError>` — normalizes `code`, hashes `SHA-512(PAKE_DOMAIN || b":" || normalized_6_digits)`, reduces mod Ed25519 group order `L` via `Scalar::from_bytes_mod_order_wide`, and returns canonical 32-byte scalar encoding (`Scalar::to_bytes()`).
- **Host Short Authentication String (SAS):**
  - `pub fn format_host_sas(host_ed25519_pubkey: &[u8; 32]) -> String` — computes `SHA-256(HOST_SAS_DOMAIN || host_ed25519_pubkey)`, encodes the first 60 bits (12 × 5-bit groups) using an unambiguous 32-char Crockford-style uppercase alphabet `ABCDEFGHJKLMNPQRSTUVWXYZ23456789` (omitting `0`, `1`, `I`, `O`), formatted as `"XXXX-XXXX-XXXX"`.
  - `pub fn normalize_host_sas(raw: &str) -> String` — trims, uppercases, removes `'-'` and spaces, for case/hyphen-insensitive comparison (e.g., `--yes-sas`).
- **RFC 9382 SPAKE2-Ed25519 state machines (all secret scalars/keys implement `Zeroize`/`Drop` and redact `Debug`):**
  - Transcript `TT`: length-prefixed (`u64` little-endian byte length per RFC 9382 §3.3) concatenation of:
    1. `PAKE_DOMAIN` (`b"perigee-pair-pake-v1"`)
    2. `client_ed25519_pubkey` (32 bytes)
    3. `host_ed25519_pubkey` (32 bytes)
    4. `share_a` (32 bytes compressed Edwards point `pA = x*G + w*M`)
    5. `share_b` (32 bytes compressed Edwards point `pB = y*G + w*N`)
    6. `k_bytes` (32 bytes compressed cofactor-cleared shared point `K = 8*x*(pB - w*N) == 8*y*(pA - w*M)`)
    7. `w_bytes` (32 bytes canonical scalar `w`)
  - Reject any incoming `share_a` or `share_b` that fails decompression, or produces `K.is_identity()` after cofactor multiplication (`mul_by_cofactor()`).
  - Key derivation from `TT`: `ke_seed = SHA-256(b"perigee-spake2-ke" || TT)`, `kc_a = SHA-256(b"perigee-spake2-kca" || ke_seed)`, `kc_b = SHA-256(b"perigee-spake2-kcb" || ke_seed)`, `confirm_a = hmac_sha256(&kc_a, &tt)`, `confirm_b = hmac_sha256(&kc_b, &tt)`. All confirmation comparisons MUST use `subtle::ConstantTimeEq`.
  - Public types & signatures:
    - `pub struct PakeClientState { ... }` (`Drop` zeroizes ephemeral scalar `x` and `w_bytes`; `Debug` redacts secrets)
      - `pub fn start(code: &str, client_pubkey: [u8; 32], host_pubkey: [u8; 32]) -> Result<(Self, [u8; 32]), LinkError>` (returns `(state, share_a)`)
      - `pub fn finish(self, share_b: &[u8; 32], confirm_b: &[u8; 32]) -> Result<[u8; 32], LinkError>` (verifies `confirm_b` in constant time, returns `confirm_a`, else `LinkError::Auth`)
    - `pub struct PakeServerState { ... }` (`Drop` zeroizes `expected_confirm_a`; `Debug` redacts secrets)
      - `pub fn respond(w_bytes: &[u8; 32], client_pubkey: [u8; 32], host_pubkey: [u8; 32], share_a: &[u8; 32]) -> Result<(Self, [u8; 32], [u8; 32]), LinkError>` (returns `(state, share_b, confirm_b)`)
      - `pub fn verify(self, confirm_a: &[u8; 32]) -> Result<(), LinkError>` (verifies `confirm_a` in constant time, else `LinkError::Auth`)
  - Note: HMAC-SHA256 helper is internal (RFC 2104 over `sha2::Sha256`, zero extra crate dependency) and covered by RFC 4231 test vectors in unit tests.

### §3.2 `crates/perigee-link/src/protocol.rs`

Extend `Request` and `Response` (preserving all existing variants untouched):
- Add to `Request`:
  - `PakeStart { #[serde(with = "hex32")] share_a: [u8; 32], client_pubkey: String, label: String }`
  - `PakeFinish { #[serde(with = "hex32")] confirm_a: [u8; 32] }`
  - `EnrollOsLogin { username: String, password: String, client_pubkey: String, label: String }`
- **Redacted `Debug` invariant:** Replace `#[derive(Debug)]` on `Request` with a manual `fmt::Debug` impl that prints `"<redacted>"` for `EnrollOsLogin.password` (never prints plaintext passwords in debug output or logs).
- Add to `Response`:
  - `PakeChallenge { #[serde(with = "hex32")] share_b: [u8; 32], #[serde(with = "hex32")] confirm_b: [u8; 32], host_pubkey: String }`
  - `Enrolled { host_pubkey: String }`

---

## §4 `perigee-link` Pairing Transport & 2-Stage Enrollment (`trust.rs`, `server.rs`, `client.rs`)

### §4.1 `crates/perigee-link/src/trust.rs`

Add pairing/enrollment callback trait & types (leaving existing `TrustStore` intact):
- `pub struct ActivePakeTicket { pub ticket_id: String, pub w_bytes: Zeroizing<[u8; 32]> }` (`Debug` redacts `w_bytes`)
- `pub enum PakeAuthError { NoActiveTicket, RateLimited, InvalidProof, Storage(String) }`
- `pub enum OsEnrollError { Disabled, RateLimited, InvalidCredentials, Storage(String) }`
- `pub trait PairingHandler: Send + Sync`:
  - `fn active_pake_ticket(&self) -> Result<ActivePakeTicket, PakeAuthError>`
  - `fn record_pake_failure(&self, ticket_id: &str)`
  - `fn consume_pake_and_trust(&self, ticket_id: &str, client_key: &PublicKey, label: &str) -> Result<(), PakeAuthError>`
  - `fn enroll_os_login(&self, username: &str, password: &str, client_key: &PublicKey, label: &str) -> Result<(), OsEnrollError>`

### §4.2 `crates/perigee-link/src/server.rs`

- Extend `LinkServer` builder (preserving existing builder methods and defaults):
  - `pub fn pairing_only(mut self, enabled: bool) -> Self` — when `true`, `serve_on` MUST NOT bind a QUIC UDP `DataPlane` (sets `data: None`), preventing UDP port collisions when embedded in `perigee-host`, and defaults `trust` to `Arc::new(MemoryTrustStore::new())` when `.trust(...)` was not explicitly provided.
  - `pub fn pairing_handler(mut self, handler: Arc<dyn PairingHandler>) -> Self`
- Session isolation in `ClientSessionHandler`:
  - `auth_none(user)` accepts ONLY when `self.pairing_handler.is_some()`:
    - `user == "pair-pake"` -> `SessionMode::PakePairing`
    - `user == "enroll"` -> `SessionMode::OsEnrollment`
    - All other users or when `pairing_handler.is_none()` -> `Auth::reject()`.
  - `SessionMode::PakePairing` allows ONLY `Request::PakeStart` followed by `Request::PakeFinish` (one active challenge per SSH session); any other request returns `Response::Error { code: "pairing_only", .. }`.
    - `PakeStart`: validates `client_pubkey` is Ed25519 (`parse_public_key`), fetches `ActivePakeTicket` from `PairingHandler::active_pake_ticket()`, runs `PakeServerState::respond(&ticket.w_bytes, client_ed25519, host_ed25519, &share_a)`, stores `(ticket_id, server_state, client_pk, label)` in session state, replies `Response::PakeChallenge { share_b, confirm_b, host_pubkey }`. On malformed `share_a`, calls `record_pake_failure` and returns `Response::Error { code: "auth_failed", .. }`.
    - `PakeFinish`: takes pending challenge; calls `server_state.verify(&confirm_a)`; on mismatch calls `record_pake_failure(&ticket_id)` and returns `Response::Error { code: "auth_failed", .. }`; on match calls `consume_pake_and_trust(&ticket_id, &client_pk, &label)` and replies `Response::Enrolled { host_pubkey }`.
  - `SessionMode::OsEnrollment` allows ONLY a single `Request::EnrollOsLogin { username, mut password, client_pubkey, label }`:
    - Validates `client_pubkey` is Ed25519, calls `handler.enroll_os_login(&username, &password, &client_pk, &label)` inside `tokio::task::spawn_blocking` (so blocking PAM/`LogonUserW` + failure delay never stalls the Tokio runtime!), zeroizes `password` immediately (`password.zeroize()`), and returns `Response::Enrolled { host_pubkey }` or mapped `Response::Error { code: "disabled" | "rate_limited" | "auth_failed" | "storage_error", .. }`.
  - Existing `auth_publickey` and legacy `auth_password("pair", secret)` paths remain intact so all existing `perigee-link` tests pass unchanged.

### §4.3 `crates/perigee-link/src/client.rs`

Add zero-hex client pairing APIs (leaving `LinkClient::connect` and legacy `LinkClient::pair` intact):
- Unpinned pairing SSH handler (`UnpinnedEd25519Handler`): accepts ONLY raw Ed25519 `PublicKeyOrCertificate::PublicKey` (rejects certificates and non-Ed25519 keys) and records the exact observed `[u8; 32]` Ed25519 public key for transcript binding / SAS verification.
- `LinkClient::pair_pake(addr: SocketAddr, code: &str, identity: &PrivateKey, label: &str) -> Result<PublicKey, LinkError>`:
  1. Connects SSH with `UnpinnedEd25519Handler`, authenticates `authenticate_none("pair-pake")`, opens `perigee-control/1`.
  2. Runs `PakeClientState::start(code, client_ed25519, observed_host_ed25519)` -> sends `Request::PakeStart`.
  3. Receives `Response::PakeChallenge { share_b, confirm_b, host_pubkey }`: verifies parsed `host_pubkey` equals `observed_host_pubkey` (`LinkError::HostKeyMismatch` otherwise), calls `state.finish(&share_b, &confirm_b)` -> sends `Request::PakeFinish { confirm_a }`.
  4. Receives `Response::Enrolled { host_pubkey }`: verifies equality with `observed_host_pubkey` and returns `observed_host_pubkey`.
- `pub struct OsEnrollmentLink` (holds the live verified SSH `Handle`, `ChannelStream`, and `server_pubkey: PublicKey` across SAS confirmation — zero TOCTOU!):
  - `LinkClient::begin_os_enrollment(addr: SocketAddr) -> Result<OsEnrollmentLink, LinkError>` (connects with `UnpinnedEd25519Handler`, authenticates `authenticate_none("enroll")`, opens `perigee-control/1`, sends ZERO credentials).
  - `pub fn server_public_key(&self) -> &PublicKey`
  - `pub fn server_ed25519_bytes(&self) -> [u8; 32]`
  - `pub fn host_sas(&self) -> String` (delegates to `pake::format_host_sas(&self.server_ed25519_bytes())`)
  - `pub async fn complete(mut self, username: &str, password: &str, identity: &PrivateKey, label: &str) -> Result<PublicKey, LinkError>` (sends `Request::EnrollOsLogin` over the SAME open SSH channel, expects `Response::Enrolled { host_pubkey }` matching `self.server_pubkey`, returns `self.server_pubkey`).

---

## §5 `perigee-net` Unified Host Config Dir & Pairing Engine

### §5.1 `crates/perigee-net/src/identity.rs` (re-exported in `lib.rs`)

- `pub const SYSTEM_HOST_CONFIG_DIR_UNIX: &str = "/var/lib/perigee";`
- `pub fn default_host_config_dir() -> Option<PathBuf>` — delegates to `default_host_config_dir_with(|k| std::env::var(k).ok(), |p| p.is_dir())`.
- `pub fn default_host_config_dir_with(get: impl Fn(&str) -> Option<String>, dir_exists: impl Fn(&Path) -> bool) -> Option<PathBuf>`:
  1. Non-empty `PERIGEE_CONFIG_DIR` -> `Some(PathBuf::from(dir))`.
  2. Unified machine host store **if `dir_exists(&candidate)`**:
     - Windows (`cfg!(windows)`): `PathBuf::from(non_empty("ProgramData").unwrap_or("C:\\ProgramData")).join("Perigee")`.
     - Non-Windows: `PathBuf::from(SYSTEM_HOST_CONFIG_DIR_UNIX)`.
  3. Fallback to `default_config_dir_with(get)`.
- Client `default_config_dir()` and `default_config_dir_with()` remain **unchanged** (always per-user).

### §5.2 `crates/perigee-net/src/trust.rs`

- `TrustedKeys::reload_and_add(&self, key: [u8; NODE_KEY_LEN], label: &str) -> Result<()>` — acquires write lock, validates label, reloads latest on-disk `self.path` entries (if file exists), replaces any entry with matching `key` or `label`, appends new entry, atomically saves via `write_private_file` (`0600`), updates in-memory cache.
- `TrustedKeys::reload_and_pin(&self, key: [u8; NODE_KEY_LEN], label: &str) -> Result<()>` — same reload-before-write guarantee for `known_hosts` pinning (replacing only matching `label`).

### §5.3 `crates/perigee-net/src/pairing.rs` (re-exported in `lib.rs`)

- **Constants:**
  - `pub const DEFAULT_PAKE_TTL: Duration = Duration::from_secs(300);`
  - `pub const MAX_PAKE_FAILED_ATTEMPTS: u32 = 5;`
  - `pub const MAX_OS_LOGIN_FAILED_ATTEMPTS: u32 = 5;`
  - `pub const OS_LOGIN_LOCKOUT_WINDOW: Duration = Duration::from_secs(300);`
  - `pub const OS_LOGIN_FAILURE_DELAY: Duration = Duration::from_millis(500);`
  - `pub const PAIRING_TICKET_FILE_NAME: &str = "pairing_ticket.json";`
- **Public types & functions:**
  - `pub struct PairedHost { pub host_key: [u8; NODE_KEY_LEN], pub host_sas: String }`
  - `pub fn host_sas(node_key: &[u8; NODE_KEY_LEN]) -> String`
  - `pub trait OsAuthenticator: Send + Sync { fn verify(&self, username: &str, password: &str) -> Result<bool>; }`
  - `pub struct PakeTicketRecord` (serialized to `pairing_ticket.json` with `0600` via `write_private_file`):
    - Fields: `ticket_id: String`, `w_hex: String` (64 lowercase hex chars of scalar `w` — NEVER plaintext 6-digit code!), `expires_at_unix: u64`, `failed_attempts: u32`, `max_attempts: u32`, `consumed: bool`, `paired_client_key_hex: Option<String>`, `paired_client_label: Option<String>`.
    - `Debug` redacts `w_hex`.
  - `pub struct WrittenPakeTicket { pub ticket_id: String, pub code: Zeroizing<String>, pub path: PathBuf, pub expires_at_unix: u64 }`
    - `pub fn write_pake_ticket_file(config_dir: &Path, ttl: Duration) -> Result<WrittenPakeTicket>`
    - `pub fn read_pake_ticket_status(path: &Path, ticket_id: &str) -> Result<PakeTicketStatus>` where `pub enum PakeTicketStatus { Pending, Consumed(PairedClient), LockedOut, Expired, Missing }`
    - `pub fn remove_pake_ticket_file(path: &Path, ticket_id: &str)` (removes file only if it still holds `ticket_id`)
  - `pub struct OsLoginRateLimiter` — tracks global and per-username failure timestamps in a sliding `OS_LOGIN_LOCKOUT_WINDOW`, blocking once `>= MAX_OS_LOGIN_FAILED_ATTEMPTS` failures occur in the window (exposed for unit tests with injectable clock/window).
  - `pub struct HostPairingService`:
    - `pub fn new(identity: &NodeIdentity, config_dir: PathBuf, os_auth: Option<Arc<dyn OsAuthenticator>>) -> Result<Self>`
    - `pub fn set_in_memory_ticket(&self, ttl: Duration) -> Result<Zeroizing<String>>` (optional in-memory 6-digit PAKE ticket; otherwise reads/updates `<config_dir>/pairing_ticket.json` atomically under a mutex!)
    - `pub fn take_last_paired_client(&self) -> Option<PairedClient>`
    - `pub async fn serve_on(self: Arc<Self>, listener: TcpListener) -> Result<()>` (runs `LinkServer::builder().pairing_only(true).host_key(...).trust(...).pairing_handler(self).serve_on(listener)`)
  - `pub struct PakePairingWindow`:
    - `pub async fn bind(identity: &NodeIdentity, trusted_clients_path: PathBuf, addr: SocketAddr, ttl: Duration) -> Result<Self>`
    - `pub fn code(&self) -> &str` (formatted `"XXX-XXX"`)
    - `pub fn host_sas(&self) -> String`
    - `pub fn local_addr(&self) -> Result<SocketAddr>`
    - `pub async fn run(self) -> Result<Option<PairedClient>>`
  - **Client functions:**
    - `pub async fn pair_with_code(identity: &NodeIdentity, addr: SocketAddr, code: &str, label: &str) -> Result<PairedHost>`
    - `pub struct OsEnrollmentSession` (`host_key(&self) -> [u8; NODE_KEY_LEN]`, `host_sas(&self) -> String`, `pub async fn complete(self, identity: &NodeIdentity, username: &str, password: &str, label: &str) -> Result<PairedHost>`)
    - `pub async fn begin_os_enrollment(addr: SocketAddr) -> Result<OsEnrollmentSession>`
- **Backward compatibility during Phase 22:** Legacy `PairingWindow` and `pair_with_host` remain compiling until `STEP 22F`/`22G`/`22H` migrate callers (may remain as deprecated/internal or kept compiling if `perigee-net` tests exercise them).

---

## §6 `perigee-host` OS Auth, Broker `AUTH` RPC & Embedded Pairing Listener

### §6.1 `crates/perigee-host/src/auth.rs` (NEW, exported as `pub mod auth;` in `lib.rs`)

- Cross-platform validation helpers (unit-tested on Linux):
  - `pub fn validate_os_credentials(username: &str, password: &str) -> Result<()>` — rejects empty/whitespace-only username, empty password, embedded NUL (`'\0'`), control chars (`'\n'`, `'\r'`), or usernames exceeding 256 bytes / passwords exceeding 1024 bytes.
  - `pub fn split_windows_domain_user(username: &str) -> Result<(&str, &str)>` — splits `"DOMAIN\\user"` -> `Ok(("DOMAIN", "user"))`; bare `"user"` -> `Ok((".", "user"))`; rejects empty domain or user parts (e.g., `"\\user"`, `"DOMAIN\\"`) with `Err`.
- Platform `OsAuthenticator` implementations:
  - **Windows (`#[cfg(target_os = "windows")]`):** `pub struct Win32LogonAuthenticator` implementing `perigee_net::OsAuthenticator`:
    - Calls `windows::Win32::Security::LogonUserW` with `LOGON32_LOGON_NETWORK` (`LOGON32_PROVIDER_DEFAULT`), preceded by a `// SAFETY:` comment.
    - Converts UTF-16 password into `Zeroizing<Vec<u16>>` so it is zeroized immediately after `LogonUserW`.
    - Immediately closes the returned `HANDLE` via `windows::Win32::Foundation::CloseHandle` on `Ok(())`.
    - Maps `ERROR_LOGON_FAILURE` / `ERROR_ACCOUNT_RESTRICTION` / `ERROR_ACCOUNT_DISABLED` / `ERROR_ACCOUNT_LOCKED_OUT` to `Ok(false)` (never leaking account-existence details).
  - **Linux (`#[cfg(target_os = "linux")]`):**
    - `pub struct PamAuthenticator` implementing `perigee_net::OsAuthenticator`:
      - Rejects root (`uid == 0`) via `libc::getpwnam_r` before invoking PAM.
      - Dynamically loads `libpam.so.0` via `libc::dlopen` + `dlsym` (`pam_start`, `pam_authenticate`, `pam_acct_mgmt`, `pam_end`) with explicit `// SAFETY:` comments (zero build-time `-lpam` / `libpam0g-dev` requirement).
      - Uses PAM service name `"login"` (or `"perigee"` falling back to `"login"`), supplies password in `PAM_PROMPT_ECHO_OFF` conversation callback using a `Zeroizing<CString>`, zeroizes conversation buffer on drop, and returns `Ok(true)` iff both `pam_authenticate` and `pam_acct_mgmt` return `PAM_SUCCESS` (`0`).
    - `pub struct LinuxBrokerOsAuthenticator { socket_path: PathBuf }` implementing `perigee_net::OsAuthenticator`:
      - Delegates verification to `crate::backends::broker::request_broker_auth(&self.socket_path, username, password)`.
  - `pub fn default_os_authenticator(broker_socket: Option<&Path>) -> Option<Arc<dyn OsAuthenticator>>`:
    - Windows -> `Some(Arc::new(Win32LogonAuthenticator))`.
    - Linux -> `broker_socket.map(|p| Arc::new(LinuxBrokerOsAuthenticator::new(p.to_path_buf())) as Arc<dyn OsAuthenticator>)` (or `Some(Arc::new(PamAuthenticator))` when running interactively without a broker socket).
    - Other OSes (macOS) -> `None` (cleanly reports OS-login enrollment disabled).

### §6.2 `crates/perigee-host/src/backends/broker.rs` & `packaging/linux/perigee-capture-broker.service`

- Extend `CaptureBroker` with an `AUTH` RPC over the existing Unix domain socket:
  - Wire format (bounded, zero password logging):
    - Line 1: `"AUTH <username_len> <password_len>\n"` (validated against `MAX_AUTH_USERNAME_BYTES = 256`, `MAX_AUTH_PASSWORD_BYTES = 1024`).
    - Followed by exact `<username_len>` UTF-8 bytes + `<password_len>` UTF-8 bytes read into `Zeroizing<Vec<u8>>` with `REQUEST_READ_TIMEOUT`.
    - Reply: `"OK\n"` (authenticated), `"DENIED\n"` (invalid credentials or root rejected), or `"ERR <reason>\n"`.
  - **Concurrency & isolation invariants:**
    - `AUTH` requests MUST NOT acquire or consume a `MAX_BROKER_CONCURRENT_WORKERS` capture-worker slot.
    - `AUTH` requests MUST run with a bounded concurrent auth cap (e.g., `MAX_BROKER_CONCURRENT_AUTH = 4`) on a spawned thread so `serve_listener` never blocks.
    - `CaptureBroker` accepts an injectable `Arc<dyn OsAuthenticator>` (`with_os_authenticator`), defaulting to `Arc::new(PamAuthenticator)`.
  - Public client helper: `pub fn request_broker_auth(socket_path: &Path, username: &str, password: &str) -> Result<bool>`.
- `packaging/linux/perigee-capture-broker.service`:
  - Add `CAP_DAC_READ_SEARCH` to both `AmbientCapabilities=` and `CapabilityBoundingSet=` so `pam_unix.so` inside `capture-broker` can verify `/etc/shadow` across Debian, Ubuntu, Fedora, RHEL, SUSE, and Arch while `perigee-host.service` retains `NoNewPrivileges=yes` and `CAP_NET_RAW` only.

### §6.3 `crates/perigee-host/src/{daemon.rs, host.rs, lib.rs}`

- `HostOptions`:
  - Add `pub pair_port: Option<u16>` (default `None` — resolves to `0` when `bind_addr.port() == 0` so parallel tests never collide on `4434`, and to `DEFAULT_PAIRING_PORT` (`4434`) when `bind_addr.port() != 0`; `--pair-port <PORT>` / `PERIGEE_PAIR_PORT`, `--no-pair-listener` sets `enable_pairing_listener = false`).
  - Add `pub enable_pairing_listener: bool` (default `true`).
  - Add `pub os_enrollment: bool` (default `true`; `--no-os-enrollment` / `PERIGEE_OS_ENROLLMENT=0|false` disables).
- `host_config_dir(options)`: switch fallback from `default_config_dir` to `perigee_net::default_host_config_dir` (D6).
- `PerigeeHostDaemon` (`daemon.rs`):
  - Store optional embedded pairing binding (`pairing_addr: Option<SocketAddr>` + takeable pairing server state + optional `Arc<dyn OsAuthenticator>` override via `set_os_authenticator` for loopback tests) while keeping `bind_host` synchronous and preserving `bind_host`/`run_host` return/parameter signatures so `main.rs`, `windows_service.rs`, and `perigee-cli/src/main.rs` require zero breaking call-site changes!
  - Expose `pub fn pairing_addr(&self) -> Option<SocketAddr>` and `pub fn set_os_authenticator(&self, auth: Option<Arc<dyn OsAuthenticator>>)` on `PerigeeHostDaemon`.
  - `run_host`: if `daemon` holds a bound pairing listener, run `HostPairingService::serve_on` concurrently with the QUIC accept loop in `tokio::select!`, stopping cleanly on `shutdown`.
- `HostAdmin::Identity`:
  - Add `sas_only: bool` (`perigee-host identity [--sas] [--config-dir <DIR>]`): default (`sas_only = false`) prints the 64-hex node key (preserving scripted escape-hatch compatibility); `--sas` prints `host_sas(&identity.public_key())` (`XXXX-XXXX-XXXX`).
  - `bind_host` logs `host_sas = %host_sas(&identity.public_key())` at startup `info!`.
- `run_host_pair` (`perigee-host pair`):
  - Default `PairArgs::ttl` updated to `DEFAULT_PAKE_TTL` (`300 s`).
  - Tries `PakePairingWindow::bind(...)` on `args.bind_addr`.
  - If binding succeeds: announces `Pairing code: XXX-XXX`, `Host verification code (SAS): XXXX-XXXX-XXXX`, and `perigee pair <HOST> --code XXX-XXX` (ZERO 64-char hex keys or 32-char hex secrets in output!) and awaits `window.run()`.
  - If `TcpListener::bind` fails with `io::ErrorKind::AddrInUse` (meaning the `perigee-host` service is already listening on `pair_port`!): writes `<config_dir>/pairing_ticket.json` via `write_pake_ticket_file(&config_dir, args.ttl)`, announces the exact same 6-digit `XXX-XXX` code + SAS, polls `read_pake_ticket_status` until `Consumed(client)` / `LockedOut` / `Expired` (cleaning up via `remove_pake_ticket_file` on drop/exit).

---

## §7 `perigee-cli` & `perigee-tui` Zero-Hex-Key UX & `BUG-0121`

### §7.1 `crates/perigee-cli/src/{lib.rs, main.rs}`

- Redesigned `ClientPairArgs` & `ClientPairMethod`:
  - `pub enum ClientPairMethod { Code(Zeroizing<String>), OsLogin { username: Option<String>, yes_sas: Option<String> } }` (custom `Debug` redacting code if needed).
  - `pub struct ClientPairArgs { pub target: String, pub method: ClientPairMethod, pub label: String, pub pair_port: u16, pub save_profile: Option<String>, pub config_dir: Option<PathBuf> }`
  - CLI syntax:
    - `perigee pair <HOST[:PORT]> --code <XXX-XXX> [--label <NAME>] [--pair-port <PORT>] [--save-profile <NAME>] [--config-dir <DIR>]`
    - `perigee pair <HOST[:PORT]> --os-login [--user <USER>] [--yes-sas <SAS>] [--label <NAME>] [--pair-port <PORT>] [--save-profile <NAME>] [--config-dir <DIR>]`
    - `--label` defaults to system hostname (falling back to `"perigee-client"`) if omitted, so minimal invocation is just `perigee pair <HOST> --code 123-456`!
    - **Security invariant:** NEVER accept `--password` on CLI argv (visible in process listings). For `--os-login`, connect via `begin_os_enrollment`, display `Host verification code (SAS): XXXX-XXXX-XXXX`, verify user confirmation (`[y/N]` prompt or exact normalized `--yes-sas` match) BEFORE reading password without terminal echo (`crossterm` raw-mode reader into `Zeroizing<String>`, with an injectable prompt/password callback for headless unit tests!).
    - On success: auto-pin `paired.host_key` in `known_hosts` via `TrustedKeys::reload_and_pin` under `canonical_target(&args.target)`, and if `--save-profile <NAME>` is provided (or a profile matching the host address doesn't exist when `--save-profile` is set), upsert into `ProfileStore`.
    - `perigee trust add <TARGET> <HOST_KEY>` remains untouched as the scripted CLI escape hatch.

### §7.2 `crates/perigee-tui/src/{forms.rs, app.rs, ui.rs, runner.rs, lib.rs}` (`BUG-0121`)

- **Container Tree & Wireframe Layout (`PairForm` + `SasConfirm` modals; Phosphor Black / CRT Amber, `MIN_TUI_WIDTH=60`, `MIN_TUI_HEIGHT=18`, `WIDE_LAYOUT_BREAKPOINT=84`):**
  ```text
  Root Frame (60x18 .. 120x36)
  └── Centered Modal Overlay (Clear + Bordered Block, active CRT amber border)
      ├── PairForm Modal (width: min(70, area.w-2), height: min(16, area.h-2))
      │   ├── Field rows (1 row each, horizontal window_single_line):
      │   │   ├── [CODE mode]     Method (< 6-Digit Code >) | Target | Pairing Port | 6-Digit Code | Client Label
      │   │   └── [OS-LOGIN mode] Method (< OS Login >)     | Target | Pairing Port | Username     | Password (***) | Client Label
      │   ├── Dynamic [ERR] region (estimate_wrapped_rows shrink loop — zero clipping at 60x18 / 84x18!)
      │   └── Hint footer ("Left/Right: Method | Tab: Field | Enter: Pair | Esc: Cancel")
      └── SasConfirm Modal (width: min(64, area.w-2), height: min(13, area.h-2))
          ├── Header badge: "[SAS] Verify Host Before Sending Password"
          ├── Target & Username lines (window_single_line)
          ├── Highlighted SAS box: "Host Verification Code:  XXXX-XXXX-XXXX"
          ├── Dynamic [ERR] region (if confirmation/enrollment fails)
          └── Footer: "[Enter] Trust & Enroll   [Esc] Cancel"
  ```
- **Data types (`forms.rs`):**
  - `pub enum PairMethod { Code, OsLogin }`
  - `pub enum PairFormField { Method, Target, PairingPort, Code, Username, Password, Label }` (active field traversal skips irrelevant fields for the current `PairMethod`: `Code` visits `[Method, Target, PairingPort, Code, Label]`; `OsLogin` visits `[Method, Target, PairingPort, Username, Password, Label]`).
  - `PairFormState`: holds `method`, `target`, `pairing_port`, `code`, `username`, `password: ZeroizingSecret`, `label`, `active_field`, `error`; `toggle_method()` switches `Code <-> OsLogin` on `Left`/`Right`/`Space` when `active_field == Method`. Zero `host_key_hex` field!
  - `pub struct SasConfirmState { pub target: String, pub canonical_target: String, pub pair_addr: SocketAddr, pub username: String, pub label: String, pub host_key: [u8; NODE_KEY_LEN], pub host_sas: String, pub error: Option<String> }`
  - `ModalState::SasConfirm(SasConfirmState)` added alongside `PairForm`, `TrustManager`, `ProfileForm`, `ConfirmDelete`.
  - `TuiAction`: replace `PairHost(PairSubmission)` with `PairWithCode(PairCodeSubmission)`, `BeginOsEnrollment(OsEnrollmentRequest)`, `ConfirmOsEnrollment`, and `CancelOsEnrollment` (runner holds `Option<PendingOsEnrollment { session: OsEnrollmentSession, request: OsEnrollmentRequest }>` across the `SasConfirm` modal, dropping/closing it immediately on `TuiAction::CancelOsEnrollment` or whenever `!matches!(app.modal(), ModalState::SasConfirm(_))`).
  - `crates/perigee-tui/src/lib.rs`: update `pub use forms::{...};` root re-exports to replace `PairSubmission` with `OsEnrollmentRequest, PairCodeSubmission, PairMethod, SasConfirmState` (preserving AGENTS.md §1 re-export invariant).
- **Profile & trust auto-sync on success (`app.rs`):**
  - `apply_pair_result` pins `paired.host_key` in `known_hosts` under `canonical_target` AND ensures a saved `ConnectionProfile` exists in `ProfileStore` for `canonical_target` (if no profile with `host_address == canonical_target` exists, creates one named from `canonical_target` / label; reloads profiles & trust immediately so the user can press `Enter` to connect).
- **`BUG-0121` closure (`ui.rs`):**
  - Both `render_pair_form_modal` and `render_trust_manager_modal` MUST size `[ERR]` text via an `estimate_wrapped_rows` shrink loop (matching `render_profile_form_modal`) so multi-word error messages never clip past modal inner height at `60x18`, `84x18`, or `120x36`.
  - `TrustManager` retains `PinTarget` + `PinHostKeyHex` (advanced manual pin) with horizontal `window_single_line` scrolling and zero `[ERR]` clipping at `60x18` / `84x18` / `120x36`.

---

## §8 Cross-Step Invariants, `.rocket/` Hierarchy & Nebulous Traceability

- **Secrets hygiene:** All passwords, PAKE codes, scalar `w` bytes, and ephemeral SPAKE2 scalars MUST use `zeroize::Zeroize` / `Zeroizing`, redact in `fmt::Debug`, and NEVER appear in `tracing` logs or CLI argv.
- **No COSMIC libs / no `bincode`:** Zero COSMIC libraries; `perigee-link` continues using `serde_json` (`MAX_FRAME = 1 MiB`); `perigee-protocol` continues using `postcard` (`MAX_WIRE_FRAME_BYTES = 16 MiB`).
- **Locked builds:** Only `STEP 22B` modifies `Cargo.toml` / `Cargo.lock` (promoting already-locked crates offline). All other steps run strictly `--locked` with zero manifest/lockfile changes.
- **`.rocket/` hierarchy invariant:** Updates to `.rocket/components/perigee_link.toml` (`parent_id = "perigee_core"`) and `.rocket/components/perigee_host.toml` preserve all existing `parent_id` and `.rocket/project.toml` `kind = "contains"` edges, verified with `rktb --path . audit --strict` (zero `[ERROR]` and zero `[WARN] HierarchyDrift`).

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `BUG-0147` | `§1` | `STEP 22A` |
| `BUG-0121` | `§7.2` | `STEP 22H` |
| `FEAT-0005` | `§7.1`, `§7.2` | `STEP 22G`, `STEP 22H`, `[USER] 22I` |
| `BUG-0143`, `BUG-0144`, `FEAT-0008`, `FEAT-0010` (carried live checks) | — | `[USER] 22I` |
