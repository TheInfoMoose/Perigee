# Phase 18 Authoritative Interface Reference

**Phase goal:** Close Phase 17b's two high-severity Media Foundation defects (`BUG-0113`, `BUG-0114`), add reusable multi-session `winit` event-loop support in `perigee-client`, and deliver the cross-platform `crates/perigee-tui` (`ratatui` + `crossterm`, Phosphor Black / CRT Amber palette, standard non-Vim bindings) wired into `perigee` (`perigee tui` + interactive TTY default) for saved connections, add/edit/delete forms, SSH pairing & host-key pinning, and live `wgpu` viewport handoff (`FEAT-0005`).
**Scope:** `perigee_host` (`crates/perigee-host`), `perigee_client` (`crates/perigee-client`), `perigee_tui` (`crates/perigee-tui`, new workspace member under `perigee_cli`), `perigee_cli` (`crates/perigee-cli`), `.rocket/components/perigee_tui.toml`, `README.md`.

---

## §1 Media Foundation Worker State Machines (`BUG-0113`, `BUG-0114`)

### §1.1 `crates/perigee-host/src/encoder_mf.rs` (`BUG-0113`)
Pure cross-platform helpers (outside `#[cfg(target_os = "windows")] mod win_mf`, compiled and unit-tested on Linux, Windows, and macOS):

```rust
pub const MAX_MF_KEYFRAME_PIPELINE_DEPTH: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfEncodeOutcomeAction {
    /// Emit the produced sample as-is (either a real CleanPoint keyframe, a normal delta frame,
    /// an earlier buffered pre-keyframe P-frame still within the pipeline window, or a frame
    /// accepted after the one-shot reopen guard was already spent).
    EmitFrame {
        is_keyframe: bool,
        keep_pending_keyframe: bool,
    },
    /// The MFT failed to emit a CleanPoint after the buffered pipeline window drained and has
    /// not yet been reopened once since the last CleanPoint; reopen the MFT once and retry.
    ReopenOnce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MfKeyframePipelineState {
    buffered_in_flight: u32,
    awaiting_keyframe_window: Option<u32>,
    reopened_without_clean_point: bool,
}
```

Required public/module methods on `MfKeyframePipelineState`:
- `pub fn new() -> Self`
- `pub fn on_mft_opened(&mut self, preserve_reopen_guard: bool)`: resets `buffered_in_flight = 0` and `awaiting_keyframe_window = None`; clears `reopened_without_clean_point = false` only when `!preserve_reopen_guard` (e.g., initial open, resolution change, or HW→SW fallback; when reopening for a missing `CleanPoint`, pass `preserve_reopen_guard = true`).
- `pub fn on_need_more_input(&mut self, requested_keyframe: bool)`: saturating-increments `buffered_in_flight` (capped at `MAX_MF_KEYFRAME_PIPELINE_DEPTH`, because each `NeedMoreInput` call feeds 1 input sample and pulls 0 outputs -> +1 steady-state pipeline depth). If `requested_keyframe` and `awaiting_keyframe_window.is_none()`, arms `awaiting_keyframe_window = Some(self.buffered_in_flight.saturating_sub(1))` (representing pre-keyframe frames already queued ahead of this keyframe submission).
- `pub fn on_produced(&mut self, requested_keyframe: bool, is_keyframe: bool) -> MfEncodeOutcomeAction`:
  - Does **NOT** decrement `buffered_in_flight` (`ActiveMft::encode_nv12` always submits 1 input sample and drains at most 1 output sample per call, so `Produced` is +1 in / -1 out = 0 net change to steady-state MFT pipeline depth; `buffered_in_flight` resets to `0` only on `on_mft_opened`).
  - If `is_keyframe`: clears `awaiting_keyframe_window = None` and `reopened_without_clean_point = false`; returns `EmitFrame { is_keyframe: true, keep_pending_keyframe: false }`.
  - If `!is_keyframe`:
    - If `requested_keyframe` and `awaiting_keyframe_window.is_none()`:
      - If `self.buffered_in_flight > 0`: this output is one of the `buffered_in_flight` earlier pre-keyframe frames already queued in the MFT ahead of the forced keyframe just submitted; set `awaiting_keyframe_window = Some(self.buffered_in_flight - 1)` and return `EmitFrame { is_keyframe: false, keep_pending_keyframe: true }` (do **not** destroy `*active`!).
      - Else (`self.buffered_in_flight == 0`): if `!self.reopened_without_clean_point`, set `self.reopened_without_clean_point = true` and return `ReopenOnce`; otherwise return `EmitFrame { is_keyframe: false, keep_pending_keyframe: false }` (prevents 0-frame livelock).
    - Else if `let Some(remaining) = self.awaiting_keyframe_window`:
      - If `remaining > 0`: set `self.awaiting_keyframe_window = Some(remaining - 1)` and return `EmitFrame { is_keyframe: false, keep_pending_keyframe: true }` (wait for the in-flight keyframe without tearing down `*active`).
      - Else (`remaining == 0`): clear `awaiting_keyframe_window = None`; if `!self.reopened_without_clean_point`, set `self.reopened_without_clean_point = true` and return `ReopenOnce`; otherwise return `EmitFrame { is_keyframe: false, keep_pending_keyframe: false }`.
    - Else (`!requested_keyframe` and `awaiting_keyframe_window.is_none()`): return `EmitFrame { is_keyframe: false, keep_pending_keyframe: false }`.
- `pub fn buffered_in_flight(&self) -> u32`
- `pub fn awaiting_keyframe_window(&self) -> Option<u32>`
- `pub fn reopened_without_clean_point(&self) -> bool`

Windows worker (`win_mf::encode_on_worker`) invariants:
- Maintain `keyframe_pipeline: MfKeyframePipelineState` on the worker loop alongside `active`, `allow_hardware`, `frame_counter`, `pending_keyframe`.
- Reset `keyframe_pipeline.on_mft_opened(false)` on initial open, resolution change, and HW→SW fallback; reset `keyframe_pipeline.on_mft_opened(true)` on one-shot `ReopenOnce`.
- On `MfEncodeOutcomeAction::ReopenOnce`: if `ActiveMft::open(..., *allow_hardware)` or `reopened.encode_nv12(...)` returns `Err` while `*allow_hardware` and the attempted/reopened backend was hardware (or `ActiveMft::open` failed with `*allow_hardware == true`), route the error into the HW→SW fallback path (`*allow_hardware = false`, `*active = None`, `keyframe_pipeline.on_mft_opened(false)`, open software MFT and encode) instead of propagating `Err` via `?`.
- On both the `ReopenOnce` retry outcome and the `FallbackToSoftware` retry outcome:
  - `NeedMoreInput` -> call `keyframe_pipeline.on_need_more_input(true)`, set `*pending_keyframe = true`, and return `Ok((None, backend))`.
  - `Produced { payload, is_keyframe }` -> if `is_keyframe`, clear `reopened_without_clean_point` via `keyframe_pipeline.on_produced(true, true)` (setting `*pending_keyframe = false`); if `!is_keyframe`, emit the frame as-is with `*pending_keyframe = false` (never triggering a second reopen loop).
- On `MfEncodeOutcomeAction::EmitFrame { is_keyframe, keep_pending_keyframe }`: set `*pending_keyframe = keep_pending_keyframe` (never blindly clear `*pending_keyframe` while waiting for an in-flight keyframe; never fabricate `is_keyframe = true`).
- Preserve existing `resolve_mf_clean_point`, `classify_mf_encode_error`, `MfAsyncEventState`, and backlog boundaries (`BUG-0112`, `BUG-0115`, `BUG-0116`, `BUG-0117` untouched).

### §1.2 `crates/perigee-client/src/decode_mf.rs` (`BUG-0114`)
Pure cross-platform additions (outside `#[cfg(target_os = "windows")] mod win_mf`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfDecoderWorkerDisposition {
    KeepActive,
    FallbackToSoftware,
    /// Disable hardware (`*allow_hardware = false`) and drop `*active = None` without trying
    /// to decode a non-keyframe delta frame on a brand-new software MFT, so the next LossReport
    /// keyframe opens the software MFT cleanly instead of reopening the failing hardware MFT.
    DisableHardwareAndReset,
    ResetActive,
}

pub fn classify_mf_decode_error_with_history(
    allow_hardware: bool,
    has_decoded_frame: bool,
    frame_is_keyframe: bool,
    saw_keyframe_since_open: bool,
    active_is_hardware: bool,
    is_need_more_input: bool,
) -> MfDecoderWorkerDisposition;
```

Rules for `classify_mf_decode_error_with_history`:
1. If `is_need_more_input` -> `KeepActive`.
2. If `allow_hardware && active_is_hardware && !has_decoded_frame`:
   - If `frame_is_keyframe` -> `FallbackToSoftware` (immediately disable HW, open SW MFT, and decode this keyframe).
   - Else if `saw_keyframe_since_open` -> `DisableHardwareAndReset` (disable HW, reset `*active = None` and `saw_keyframe_since_open = false`, return `Err` so `session.rs` requests a fresh keyframe via `LossReport` which will then open SW).
   - Else -> `ResetActive` (corrupt/orphaned delta frame before any keyframe was ever submitted; do not blame HW).
3. Otherwise -> `ResetActive`.

Preserve existing `classify_mf_decode_error(allow_hardware, has_decoded_frame, frame_is_keyframe, active_is_hardware, is_need_more_input)` by delegating to `classify_mf_decode_error_with_history(..., false, ...)` so existing tests stay valid.

Windows worker (`win_mf::decode_on_worker`) invariants:
- Track `saw_keyframe_since_open: bool` on the worker loop; initialize `false` whenever `ActiveDecoderMft::open` opens/reopens an MFT.
- When `frame.is_keyframe` is true before calling `decode_frame(frame)`, set `saw_keyframe_since_open = true` (even if `decode_frame` returns `Ok(MfDecodeStepOutcome::NeedMoreInput)`).
- On `Err(err)`: call `classify_mf_decode_error_with_history(*allow_hardware, *has_decoded_frame, frame.is_keyframe, *saw_keyframe_since_open, active_is_hardware, false)`.
  - `FallbackToSoftware`: set `*allow_hardware = false`, `*active = None`, `*saw_keyframe_since_open = false`, open SW MFT, mark `*saw_keyframe_since_open = frame.is_keyframe`, decode frame on SW MFT.
  - `DisableHardwareAndReset`: log warning, set `*allow_hardware = false`, `*active = None`, `*saw_keyframe_since_open = false`, return `Err(err)`.
  - `ResetActive`: set `*active = None`, `*saw_keyframe_since_open = false`, return `Err(err)`.

---

## §2 Reusable Multi-Session Viewport Event Loop (`crates/perigee-client`)

### §2.1 `crates/perigee-client/src/window.rs` & `crates/perigee-client/src/lib.rs`
`winit` 0.30.13 forbids calling `EventLoop::new()` more than once per process (`EventLoopError::RecreationAttempt`). To allow `perigee-tui` to connect, disconnect back to the TUI, and connect again in the same process on Linux, Windows, and macOS:

```rust
/// Reusable main-thread `winit` event loop wrapper supporting multiple sequential viewer
/// sessions in a single process via `EventLoopExtRunOnDemand::run_app_on_demand`.
///
/// The underlying `EventLoop` is initialized lazily on the first viewport launch so headless
/// TUI sessions (profile/trust editing over SSH) never fail when no GUI display server exists.
pub struct ViewerEventLoop { /* private fields: inner: Option<EventLoop<()>> */ }

impl Default for ViewerEventLoop { ... }

impl ViewerEventLoop {
    /// Creates an uninitialized reusable event loop handle (succeeds headlessly).
    pub fn new() -> Self;

    /// Returns `true` once the underlying OS `winit::event_loop::EventLoop` has been created.
    pub fn is_initialized(&self) -> bool;

    /// Runs a viewer window session on the calling (main) thread, creating or reusing the
    /// underlying `EventLoop` via `run_app_on_demand`.
    pub fn run_viewer_window(
        &mut self,
        config: ViewerWindowConfig,
        frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>,
        input_tx: tokio::sync::mpsc::Sender<InputEvent>,
        shutdown_tx: tokio::sync::watch::Sender<bool>,
    ) -> Result<()>;

    /// Same as [`Self::run_viewer_window`] with live [`ViewerConnectionState`] title feedback.
    pub fn run_viewer_window_with_status(
        &mut self,
        config: ViewerWindowConfig,
        frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>,
        input_tx: tokio::sync::mpsc::Sender<InputEvent>,
        shutdown_tx: tokio::sync::watch::Sender<bool>,
        status_rx: Option<tokio::sync::watch::Receiver<ViewerConnectionState>>,
    ) -> Result<()>;
}
```

Invariants:
- Re-export `ViewerEventLoop` from `crates/perigee-client/src/lib.rs` alongside `run_viewer_window` and `run_viewer_window_with_status`.
- Existing free functions `run_viewer_window` and `run_viewer_window_with_status` remain unchanged in signature and behavior.
- Clear `self.gpu = None; self.pending_frame = None;` inside `ApplicationHandler::exiting` (in addition to dropping `app` after `run_app_on_demand` returns) so Wayland/X11/Win32/macOS window-destroy requests flush promptly before returning control to the TUI, and always send `let _ = shutdown_tx.send(true);`.

---

## §3 `crates/perigee-tui` Crate Structure, Theme & Terminal Lifecycle

### §3.1 Workspace Registration (`Cargo.toml`, `crates/perigee-tui/Cargo.toml`)
- Add `"crates/perigee-tui"` to `[workspace].members` and `perigee-tui = { path = "crates/perigee-tui", version = "0.1.0" }` to `[workspace.dependencies]` in root `Cargo.toml`.
- `crates/perigee-tui/Cargo.toml` depends exclusively on workspace-pinned crates:
  - `anyhow = { workspace = true }`, `crossterm = { workspace = true }`, `perigee-client = { workspace = true }`, `perigee-common = { workspace = true }`, `perigee-net = { workspace = true }`, `perigee-protocol = { workspace = true }`, `ratatui = { workspace = true }` (inherits workspace default features cleanly with zero Cargo feature-override warnings), `tokio = { workspace = true }`, `tracing = { workspace = true }`, `zeroize = { workspace = true }`
  - `[dev-dependencies]`: `tempfile = { workspace = true }`
- Update `Cargo.lock` and verify `cargo audit --deny warnings` and `cargo deny check` pass with zero advisories/warnings.

### §3.2 Phosphor Black & CRT Amber Theme (`crates/perigee-tui/src/lib.rs`, `pub mod theme`)
Mandatory default palette per `ui-theme-policy.md` (color-blindness safe: every semantic status always pairs color with an explicit text badge such as `[OK]`, `[ERR]`, `[WARN]`, `[INFO]`, `[★]`, `[PINNED]`, `[UNPINNED]`):
- `BG_PHOSPHOR_BLACK: Color = Color::Rgb(10, 8, 4)`
- `BG_SURFACE: Color = Color::Rgb(20, 15, 6)`
- `BG_SELECTION: Color = Color::Rgb(64, 42, 8)`
- `FG_AMBER_PRIMARY: Color = Color::Rgb(255, 191, 71)`
- `FG_AMBER_BRIGHT: Color = Color::Rgb(255, 224, 130)`
- `FG_AMBER_MUTED: Color = Color::Rgb(176, 126, 46)`
- `FG_AMBER_DIM: Color = Color::Rgb(115, 82, 30)`
- `FG_STATUS_OK: Color = Color::Rgb(255, 214, 102)`
- `FG_STATUS_WARN: Color = Color::Rgb(255, 176, 59)`
- `FG_STATUS_ERROR: Color = Color::Rgb(255, 138, 76)`
- Style helper functions (`style_base()`, `style_border_active()`, `style_border_inactive()`, `style_selection()`, `style_muted()`, `style_title()`, `style_status(StatusKind)`).

### §3.3 RAII Terminal Suspend/Restore Guard (`crates/perigee-tui/src/terminal.rs`)
```rust
/// Abstraction over terminal raw-mode / alternate-screen transitions so suspend/restore
/// ordering and panic/error cleanup are fully unit-testable without a real TTY.
pub trait TerminalLifecycle {
    fn enter(&mut self) -> anyhow::Result<()>;
    fn leave(&mut self) -> anyhow::Result<()>;
}

/// Real `crossterm` implementation: `enable_raw_mode` + `EnterAlternateScreen` + `Hide` cursor
/// on `enter()`; `Show` cursor + `LeaveAlternateScreen` + `disable_raw_mode` on `leave()`.
pub struct CrosstermLifecycle;

/// RAII guard owning terminal mode state. Calls `leave()` automatically on `Drop` if active.
pub struct TerminalModeGuard<L: TerminalLifecycle = CrosstermLifecycle> { ... }

impl<L: TerminalLifecycle> TerminalModeGuard<L> {
    pub fn enter(lifecycle: L) -> anyhow::Result<Self>;
    pub fn is_active(&self) -> bool;
    /// Suspends raw mode and alternate screen before running `f` (e.g., `wgpu` viewport),
    /// then unconditionally re-enters raw mode and alternate screen afterwards (even if `f`
    /// returns `Err`), preserving restoration safety on panic via RAII.
    pub fn suspend_for<T, F: FnOnce() -> T>(&mut self, f: F) -> anyhow::Result<T>;
    pub fn restore(&mut self) -> anyhow::Result<()>;
}
```

Invariants:
- Calling `restore()` twice is idempotent (`leave()` invoked at most once while active).
- If `f` inside `suspend_for` panics, `TerminalModeGuard` is already left in inactive state so `Drop` does not double-leave or leave the user's shell stuck in raw mode.
- Install/restore a panic-safe cleanup invariant when entering the real terminal in `runner.rs` so an unexpected panic always exits alternate screen and disables raw mode.

---

## §4 `TuiApp` State Machine, Forms, Pairing & Trust (`crates/perigee-tui/src/{app,forms}.rs`)

### §4.1 Core State & Actions (`crates/perigee-tui/src/app.rs`)
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusArea {
    ProfileList,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBanner {
    pub kind: StatusKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutcome {
    DisconnectedByUser,
    HostDisconnected { reason: String },
    Failed { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiAction {
    None,
    Quit,
    Connect(ConnectionProfile),
    /// Added in STEP 18D alongside `forms::PairSubmission`.
    PairHost(PairSubmission),
}

pub struct TuiApp { /* config_dir, profile_store, catalog, local_node_key_hex, known_hosts,
                       focus, search_query, favorites_only, selected_index, status,
                       plus modal (added in STEP 18D) */ }
```

Required public methods on `TuiApp`:
- `pub fn load(config_dir: PathBuf) -> anyhow::Result<Self>`: loads `ProfileCatalog` via `ProfileStore::in_config_dir(&config_dir)`, loads/creates `NodeIdentity` (`identity.key`), loads `TrustedKeys` (`known_hosts`), initializes `selected_index = 0` and clean status banner.
- `pub fn reload(&mut self) -> anyhow::Result<()>`: reloads `ProfileCatalog` and `TrustedKeys` from disk, clamping `selected_index` to visible filtered rows.
- `pub fn visible_profiles(&self) -> Vec<&ConnectionProfile>`: filters `catalog.profiles` by `favorites_only` and case-insensitive substring match of `search_query` against `friendly_name`, `host_address`, and `group_name`; sorts favorites first (preserving stable deterministic order by `friendly_name` case-insensitively).
- `pub fn selected_profile(&self) -> Option<&ConnectionProfile>`
- `pub fn is_favorite(&self, profile_id: &str) -> bool`
- `pub fn pinned_key_for_host(&self, host_address: &str) -> Option<TrustedKey>`: resolves `canonical_target(host_address)` and checks `known_hosts.find_by_label(...)`.
- `pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> TuiAction`
- `pub fn apply_pair_result(&mut self, target: &str, host_key: [u8; 32], result: anyhow::Result<()>)`: on `Ok(())`, pins `host_key` for `canonical_target(target)` in `TrustedKeys` (`known_hosts`), reloads `known_hosts`, closes `PairForm` modal, and sets `StatusBanner { kind: StatusKind::Ok, ... }`; on `Err(err)`, keeps modal or shows `[ERR]` status without logging any pairing secret.
- `pub fn apply_session_outcome(&mut self, profile_name: &str, outcome: SessionOutcome)`
- Accessors for renderer & tests: `focus()`, `search_query()`, `favorites_only()`, `selected_index()`, `total_profile_count(&self) -> usize`, `modal()`, `status()`, `local_node_key_hex()`, `known_hosts_entries()`, `config_dir()`.

### §4.2 Strict Standard (Non-Vim) Keybindings & Cross-Platform Key Event Filtering
Zero Vim keybindings (`h`/`j`/`k`/`l` MUST NEVER navigate or change modes; no modal insert/normal Vim states):
- **Cross-platform `crossterm` event filter (Windows parity):** `TuiApp::handle_key` MUST immediately return `TuiAction::None` whenever `key.kind == crossterm::event::KeyEventKind::Release` (on Windows, `crossterm 0.29` emits both `Press` and `Release` events for every keystroke; ignoring `Release` prevents double-moves, reverting toggles, duplicate typed characters, and accidental quit on `Esc` release). Handle `KeyEventKind::Press` and `KeyEventKind::Repeat`.
- Global: `Ctrl+C` -> `TuiAction::Quit`.
- `FocusArea::ProfileList` (when no modal is open):
  - `Up` / `Down` / `Home` / `End` / `PageUp` / `PageDown`: move `selected_index` within `visible_profiles()`.
  - `Tab` / `Shift+Tab` / `/` / `Ctrl+F`: focus `FocusArea::Search`.
  - `Enter`: emit `TuiAction::Connect(profile.clone())` if a profile is selected (otherwise set `[WARN] No connection selected. Press N to add one.`).
  - `Space` or `f` / `F`: toggle favorite on selected profile via `ProfileStore::set_favorite` + reload.
  - `s` / `S` or `Ctrl+S`: toggle `favorites_only` filter and clamp `selected_index`.
  - `n` / `N` or `Ctrl+N`: open `ModalState::ProfileForm(ProfileFormState::new_create())`.
  - `e` / `E`: open `ModalState::ProfileForm(ProfileFormState::new_edit(selected))`.
  - `d` / `D` or `Delete`: open `ModalState::ConfirmDelete { profile_id, friendly_name, host_address }`.
  - `p` / `P`: open `ModalState::PairForm(PairFormState::for_profile(selected))`.
  - `t` / `T`: open `ModalState::TrustManager(TrustManagerState::from_entries(...))`.
  - `r` / `R` or `F5`: reload profiles & trust from disk.
  - `Esc` or `q` / `Q`: if `search_query` is non-empty, clear `search_query` first (`Esc`); otherwise emit `TuiAction::Quit`.
- `FocusArea::Search` (when no modal is open):
  - Printable `KeyCode::Char(c)` (without `Ctrl`/`Alt`): append to `search_query` and reset `selected_index = 0`.
  - `Backspace`: pop last char from `search_query` and clamp `selected_index`.
  - `Esc`: clear `search_query` and return focus to `FocusArea::ProfileList`.
  - `Enter` / `Tab` / `Shift+Tab` / `Down`: return focus to `FocusArea::ProfileList` keeping `search_query`.

### §4.3 Forms, Validation, Pairing & Trust Modals (`crates/perigee-tui/src/forms.rs`)
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileFormField {
    FriendlyName,
    HostAddress,
    GroupName,
    VpnBinding,
    AutoReconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairFormField {
    Target,
    PairingPort,
    HostKeyHex,
    Secret,
    Label,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustManagerFocus {
    List,
    PinTarget,
    PinHostKeyHex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    None,
    ProfileForm(ProfileFormState),
    ConfirmDelete {
        profile_id: String,
        friendly_name: String,
        host_address: String,
    },
    PairForm(PairFormState),
    TrustManager(TrustManagerState),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairSubmission {
    pub target: String,
    pub pairing_port: u16,
    pub host_key: [u8; 32],
    pub secret: ZeroizingSecret, // implements Zeroize + ZeroizeOnDrop + redacted Debug
    pub label: String,
}
```

Required public read contract (consumed by `ui.rs` in STEP 18E without touching `forms.rs`):
- `ProfileFormState`: exposes public fields (or `pub fn` getters) `is_edit: bool`, `active_field: ProfileFormField`, `friendly_name: String`, `host_address: String`, `group_name: String`, `vpn_binding: String`, `auto_reconnect: bool`, `error: Option<String>`.
  - `new_create()` initializes from `ConnectionProfile::default()` (preserving `perigee-common`'s UUID v4 `id` generation without adding `uuid` to `perigee-tui`).
  - `new_edit(existing: &ConnectionProfile)` clones `existing` internally so non-edited fields (`id`, `admin_session_takeover`, `ask_credentials_on_connect`, `folder_shares`, `enable_speaker_audio`, `enable_mic_passthrough`) are preserved verbatim on submit.
  - Validation on submit:
    1. `friendly_name.trim()` non-empty.
    2. `host_address.trim()` non-empty and passes `perigee_client::canonical_target` + host/port syntax validation (rejecting whitespace, empty host, invalid port).
    3. `group_name.trim()` defaults to `"General"` if left empty.
    4. `vpn_binding`: trimmed; empty becomes `None`; whitespace-containing value rejected.
    5. Persists via `ProfileStore::upsert`; maps `ProfileStoreError::DuplicateProfile` / `InvalidProfile` into an inline modal error without closing the form or losing user input.
- `PairFormState`: exposes public fields (or `pub fn` getters) `active_field: PairFormField`, `target: String`, `pairing_port: String` (default `"4434"`), `host_key_hex: String`, `secret_masked(&self) -> String` (delegating to `ZeroizingSecret::masked()`, returning `'*'` per char — never exposing raw secret to renderer), `label: String` (default `"perigee-tui"`), `error: Option<String>`.
  - `Secret` is stored in `ZeroizingSecret` (`Zeroize` + `Drop` zeroization + redacted `Debug` — never logged!).
  - On `Esc` / close / drop: zeroizes `Secret`.
- `TrustManagerState`: exposes public fields (or `pub fn` getters) `focus: TrustManagerFocus`, `entries: Vec<TrustedKey>`, `selected_index: usize`, `pin_target: String`, `pin_host_key_hex: String`, `error: Option<String>`.
  - Supports inline Pin/Add (`Target` -> `canonical_target`, `HostKeyHex` -> `node_key_from_hex`, persisted via `TrustedKeys::pin`) and Remove Selected (`TrustedKeys::remove_label`), surfacing invalid hex/target errors cleanly inside the modal without losing form state.

---

## §5 Top-Down UI Layout & Live Session Runner (`crates/perigee-tui/src/{ui,runner}.rs`)

### §5.1 Top-Down Container Tree (`crates/perigee-tui/src/ui.rs`)
`pub fn render(frame: &mut ratatui::Frame<'_>, app: &TuiApp)`
Minimum supported viewport: **`60x18`** (`MIN_TUI_WIDTH = 60`, `MIN_TUI_HEIGHT = 18`). Wide breakpoint: **`84` columns** (`WIDE_LAYOUT_BREAKPOINT = 84`).
1. Root vertical split (`Layout::vertical`):
   - `[0]` Header bar (`Constraint::Length(3)`): title + short local node key + profile/filter badge.
   - `[1]` Search bar (`Constraint::Length(3)`): `Search [/]` input + `visible / total` count.
   - `[2]` Main body (`Constraint::Min(6)`):
     - Width `>= 84`: horizontal split (`Constraint::Percentage(45)` `Saved Connections` list | `Constraint::Percentage(55)` `Connection Details` wrapped panel).
     - Width `< 84`: vertical split (`Constraint::Min(5)` `Saved Connections` list / `Constraint::Length(4..=5)` compact `Selected Details` summary).
   - `[3]` Footer & status bar (`Constraint::Length(3)`): status banner with explicit badge (`[OK]`/`[ERR]`/`[WARN]`/`[INFO]`) + context-sensitive standard key hints (no Vim keys).
2. Active modal (`ModalState != None`): `Clear` + centered bordered `Rect` clamped inside `frame.area()` with all labels, long text, and validation errors wrapped/clamped cleanly inside inner bounds at both `60x18` and `120x36`.

### §5.2 Live Session Handoff & Runner (`crates/perigee-tui/src/runner.rs`)
Uses `SessionOutcome` from `§4.1` (`crate::app::SessionOutcome`, re-exported at crate root):

```rust
#[derive(Debug, Clone)]
pub struct SessionLaunchRequest {
    pub profile: ConnectionProfile,
    pub config_dir: PathBuf,
}

/// Injectable viewport/session launcher so TUI event loops and reconnect/resume flows
/// are tested headlessly while production launches the real `wgpu` + `winit` viewer.
pub trait SessionLauncher {
    fn launch(&mut self, request: SessionLaunchRequest) -> SessionOutcome;
}

/// Production launcher backed by `perigee_client::ViewerEventLoop` and
/// `perigee_client::connect_with_reconnect`.
pub struct LiveSessionLauncher { /* runtime_handle: tokio::runtime::Handle, event_loop: ViewerEventLoop */ }

impl LiveSessionLauncher {
    pub fn new(runtime_handle: tokio::runtime::Handle) -> Self;
    pub fn is_event_loop_initialized(&self) -> bool;
}

/// Entry point called by `perigee-cli` for `perigee tui` and interactive TTY launch.
pub async fn run_tui(config_dir: PathBuf) -> anyhow::Result<()>;
```

Invariants:
- Before launching a session, resolve `canonical_target(&profile.host_address)`, `resolve_host_addr`, and `load_client_auth` (`identity.key` + `known_hosts`); if host key is unpinned or address invalid, return `SessionOutcome::Failed` immediately with an actionable message (directing user to press `P` to pair or `T` to pin) without flashing a broken window.
- Wrap every `SessionLauncher::launch` call inside `terminal_guard.suspend_for(...)` so raw mode & alternate screen are disabled before the `wgpu` + `winit` window opens and unconditionally restored + cleared (`terminal.clear()`) when the window closes.
- Inside `LiveSessionLauncher::launch`, wrap any synchronous `self.runtime_handle.block_on(...)` calls (and `self.event_loop.run_viewer_window_with_status(...)`) inside `tokio::task::block_in_place` so calling `SessionLauncher::launch` from inside async `run_tui` on a multi-thread Tokio runtime never triggers Tokio's nested-`block_on` panic. Use `connect_with_reconnect` (respecting `profile.auto_reconnect` and `profile.vpn_binding`), forward `SessionState::Reconnecting` -> `ViewerConnectionState::Reconnecting { attempt }` into `ViewerEventLoop::run_viewer_window_with_status`, await clean `lifecycle_task` teardown & `session.disconnect()`, and map exit reason to `SessionOutcome`.
- Calling `LiveSessionLauncher::launch` multiple times in one TUI session reuses `ViewerEventLoop` cleanly (zero `EventLoopError::RecreationAttempt`).

---

## §6 `perigee-cli` Wiring, `.rocket/` & Docs (`crates/perigee-cli`, `.rocket/`, `README.md`)

### §6.1 `crates/perigee-cli/src/lib.rs` & `main.rs`
- Add `pub struct TuiArgs { pub config_dir: Option<PathBuf> }` and `CliCommand::Tui(TuiArgs)`.
- `parse_cli_args(&["tui", ...], ...)` parses `perigee tui [--config-dir DIR]` (`-h`/`--help` returns `CliCommand::Help`; unknown flag returns `Err`).
- `parse_cli_args(&[], ...)` **MUST still return `Ok(CliCommand::Help)`** so existing CLI tests remain green.
- Add `pub fn resolve_cli_command_with_tty<F>(args: &[String], get_env: F, is_interactive_tty: bool) -> Result<CliCommand>`:
  - When `args.is_empty() && is_interactive_tty && get_env("PERIGEE_SMOKE_TEST").is_none()`: returns `Ok(CliCommand::Tui(TuiArgs { config_dir: None }))`.
  - Otherwise (including non-TTY, explicit flags/subcommands, or `PERIGEE_SMOKE_TEST` set even in a PTY) delegates to `resolve_cli_command(args, get_env)`.
- `main.rs`:
  - Call `resolve_cli_command_with_tty(&args, |k| std::env::var(k).ok(), std::io::stdin().is_terminal() && std::io::stdout().is_terminal())?` **before** initializing `tracing_subscriber`.
  - Initialize `stderr` `tracing_subscriber` only for non-`CliCommand::Tui` commands so raw TUI output is never corrupted by `stderr` logs.
  - On `CliCommand::Tui(args)`: resolve `client_config_dir(&args.config_dir)?` and await `perigee_tui::run_tui(config_dir).await`.
- Update `USAGE` to document `perigee` (interactive TTY default -> TUI) and `perigee tui [--config-dir DIR]`.

### §6.2 `.rocket/components/perigee_tui.toml` & `README.md`
- Update `.rocket/components/perigee_tui.toml`: `kind = "interface"`, `flags = []`, populate `files = ["crates/perigee-tui/Cargo.toml", "crates/perigee-tui/src/app.rs", "crates/perigee-tui/src/forms.rs", "crates/perigee-tui/src/lib.rs", "crates/perigee-tui/src/runner.rs", "crates/perigee-tui/src/terminal.rs", "crates/perigee-tui/src/ui.rs"]`, preserve `parent_id = "perigee_cli"`, `[position]`, and `[[features]]`. Verify `rktb --path . audit --strict` exits `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
- Update `README.md`: workspace crate count (10 crates, adding `perigee-tui`), Status table (`TUI` -> **Works**; Windows DXGI/MF status accurate), CLI/TUI launch usage (`perigee` / `perigee tui`), and Roadmap section.

---

## §7 Cross-Step Invariants & Nebulous Traceability

Cross-step invariants:
- Every `cargo` verification command uses `--locked` (only `STEP 18C` updates `Cargo.lock` for `perigee-tui` + `ratatui` + `crossterm` and re-verifies `--locked` + `cargo audit --deny warnings` + `cargo deny check`; `STEP 18F` syncs `Cargo.lock` offline for the internal `perigee-cli -> perigee-tui` edge and re-verifies `--locked`).
- Zero Vim bindings anywhere in `perigee-tui`; zero COSMIC or `ST_Rust_Age` dependencies; zero Python scripts.
- All pairing secrets are masked on screen, never logged via `tracing` or `Debug`, and zeroized on close/drop.
- Backlog items (`BUG-0111`, `BUG-0112`, `BUG-0115`, `BUG-0116`, `BUG-0117`, etc.) remain untouched.

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `BUG-0113` | `§1.1` | `STEP 18A`, `[USER] 18G` |
| `BUG-0114` | `§1.2` | `STEP 18A`, `[USER] 18G` |
| `FEAT-0005` | `§2`, `§3`, `§4`, `§5`, `§6` | `STEP 18B`, `STEP 18C`, `STEP 18D`, `STEP 18E`, `STEP 18F`, `[USER] 18G` |
| `FEAT-0010` | `§1` (Windows MF blockers) | `STEP 18A`, `[USER] 18G` |
| `perigee_tui` (`cross_platform_tui`) | `§2`, `§3`, `§4`, `§5`, `§6` | `STEP 18B`–`STEP 18F`, `[USER] 18G` |
