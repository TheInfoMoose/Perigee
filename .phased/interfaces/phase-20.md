# Phase 20 Authoritative Interface Reference

**Phase goal:** Deliver `FEAT-0008` (client-native dynamic resolution scaling & headless virtual display provisioning, R6) end-to-end across `perigee-common`, `perigee-protocol`, `perigee-host`, `perigee-client`, `perigee-cli`, and `perigee-tui` within existing locked workspace dependencies (`--locked`, zero COSMIC libraries, zero unplanned `Cargo.toml`/`Cargo.lock` drift).
**Scope:** `perigee_common` (`crates/perigee-common`), `perigee_protocol` (`crates/perigee-protocol`), `perigee_host` (`crates/perigee-host`), `perigee_client` (`crates/perigee-client`), `perigee_cli` (`crates/perigee-cli`), `perigee_tui` (`crates/perigee-tui`).

---

## §1 Shared Types & Data Structures

### §1.1 `perigee-common` (`crates/perigee-common/src/models.rs`, re-exported at `crates/perigee-common/src/lib.rs`)

```rust
/// Viewer resolution scaling mode persisted per [`ConnectionProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScalingMode {
    /// Preserve remote monitor resolution and aspect-fit (letterbox) inside the local viewport.
    #[default]
    Letterbox,
    /// Emit debounced `TopologyMessage::ResizeRequest` updates matching local viewport geometry and DPI.
    Native,
}
```

- `ConnectionProfile` adds one backward-compatible field (keeping `PROFILE_STORE_SCHEMA_VERSION = 1`):
  ```rust
  #[serde(default)]
  pub scaling_mode: ScalingMode,
  ```
- `ConnectionProfile::default()` initializes `scaling_mode: ScalingMode::Letterbox`.
- `ScalingMode::as_str(&self) -> &'static str` returns `"letterbox"` or `"native"`.
- `ScalingMode::Display` formats via `as_str()`.
- `ScalingMode::FromStr` (error type `String` or `perigee_common::ScalingModeParseError` via `thiserror::Error` — specifically define `#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)] #[error("invalid scaling mode '{0}'; expected 'letterbox' or 'native'")] pub struct ScalingModeParseError(pub String);` per `AGENTS.md` §3 typed errors for library crates!) and `pub fn parse_scaling_mode(raw: &str) -> Result<ScalingMode, ScalingModeParseError>` accept case-insensitive `"letterbox"` and `"native"` (trimmed).

### §1.2 `perigee-protocol` (`crates/perigee-protocol/src/lib.rs`)

- **Zero wire-format or enum-discriminant changes.** All four existing `TopologyMessage` variants (`DisplayLayout`, `ResizeRequest`, `DisplayAdded`, `DisplayRemoved`) and `MonitorInfo` remain unchanged on the wire; only update `TopologyMessage` docstrings from reserved to active `FEAT-0008` usage.

### §1.3 `perigee-host` Headless Provisioning & Resize Types (`crates/perigee-host/src/headless.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/backends/windows.rs`, re-exported at `crates/perigee-host/src/lib.rs`)

In `crates/perigee-host/src/headless.rs`:
```rust
pub const DEFAULT_VKMS_DEVICE_NAME: &str = "perigee0";
pub const DEFAULT_VIRTUAL_DISPLAY_WIDTH: u32 = 1920;
pub const DEFAULT_VIRTUAL_DISPLAY_HEIGHT: u32 = 1080;
pub const DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplayConfig {
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: u32,
}

impl Default for VirtualDisplayConfig { ... } // DEFAULT_VKMS_DEVICE_NAME, 1920x1080 @ 60 Hz

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplayHandle {
    pub device_name: String,
    pub device_dir: std::path::PathBuf,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: u32,
}
```

In `crates/perigee-host/src/backends/mod.rs`:
```rust
pub const MIN_RESIZE_WIDTH: u32 = 320;
pub const MIN_RESIZE_HEIGHT: u32 = 240;
pub const MAX_RESIZE_WIDTH: u32 = 7680;
pub const MAX_RESIZE_HEIGHT: u32 = 4320;
pub const MIN_RESIZE_SCALE_FACTOR: f32 = 0.5;
pub const MAX_RESIZE_SCALE_FACTOR: f32 = 4.0;

#[derive(Debug, Clone, PartialEq)]
pub enum ResizeOutcome {
    /// Display mode/dimensions changed; contains the authoritative post-resize monitor layout.
    Applied(Vec<MonitorInfo>),
    /// Backend or output cannot dynamically apply the requested mode; session continues uninterrupted.
    Unsupported(String),
}
```

In `crates/perigee-host/src/daemon.rs`:
```rust
/// Maximum stand-in resize width (`1920x1080x4 = 8.29 MiB < MAX_WIRE_FRAME_BYTES`).
pub const STANDIN_MAX_RESIZE_WIDTH: u32 = 1920;
/// Maximum stand-in resize height (`1920x1080x4 = 8.29 MiB < MAX_WIRE_FRAME_BYTES`).
pub const STANDIN_MAX_RESIZE_HEIGHT: u32 = 1080;
```

In `crates/perigee-host/src/backends/windows.rs` (unconditionally compiled & re-exported in `backends/mod.rs`):
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32DisplayMode {
    pub width: u32,
    pub height: u32,
    pub bits_per_pel: u32,
    pub refresh_rate_hz: u32,
}
```

### §1.4 `perigee-client` Viewer Scaling & Session Channels (`crates/perigee-client/src/window.rs`, re-exported at `crates/perigee-client/src/lib.rs`)

Because `perigee-client` does not depend on `perigee-common` (preserving locked `Cargo.toml` and `.rocket/project.toml` boundaries), `perigee-client` defines its own decoupled scaling enum:
```rust
pub const RESIZE_REQUEST_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewerScalingMode {
    #[default]
    Letterbox,
    Native,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewerResizeCommand {
    pub monitor_id: u32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
}
```
- `ViewerWindowConfig` adds one defaulted field (preserving `..Default::default()` compatibility across callers):
  ```rust
  pub scaling_mode: ViewerScalingMode,
  ```
- Optional channel bundle passed into the extended viewer entrypoint:
  ```rust
  #[derive(Default)]
  pub struct ViewerSessionChannels {
      pub status_rx: Option<tokio::sync::watch::Receiver<ViewerConnectionState>>,
      pub resize_tx: Option<tokio::sync::mpsc::Sender<ViewerResizeCommand>>,
      pub topology_rx: Option<tokio::sync::watch::Receiver<Vec<perigee_protocol::MonitorInfo>>>,
  }
  ```

---

## §2 Public Signatures & Error Contracts

### §2.1 `perigee-host` Headless `vkms` ConfigFS Provisioning (`crates/perigee-host/src/headless.rs`)

- `pub fn validate_virtual_display_config(config: &VirtualDisplayConfig) -> anyhow::Result<()>`
  - Rejects empty or > 32-char `device_name`, or any char outside ASCII `[A-Za-z0-9_-]` (preventing `/` or `..` path traversal).
  - Rejects `width < 320 || width > 7680`, `height < 240 || height > 4320`, or `refresh_rate_hz < 30 || refresh_rate_hz > 240`.
- `pub fn provision_vkms_device_at(configfs_vkms_root: &Path, config: &VirtualDisplayConfig) -> anyhow::Result<VirtualDisplayHandle>`
  - Validates `config`, ensures `configfs_vkms_root` exists, rejects if `<root>/<device_name>` already exists (**without** removing the pre-existing directory).
  - Creates the Linux >= 6.12 `vkms` configfs hierarchy using `create_dir_all` (so both kernel-owned default groups on real configfs and synthetic tempdirs succeed): `<device_dir>/planes/plane0` + writes `"1\n"` to `type`, `<device_dir>/crtcs/crtc0`, `<device_dir>/encoders/encoder0`, `<device_dir>/connectors/connector0`, `create_dir_all` for `possible_crtcs` / `possible_encoders` directories; on `#[cfg(unix)]` creates symlinks `planes/plane0/possible_crtcs/crtc0`, `encoders/encoder0/possible_crtcs/crtc0`, `connectors/connector0/possible_encoders/encoder0`; writes `"1\n"` to `<device_dir>/enabled`.
  - On any intermediate I/O failure after creating `<root>/<device_name>`, performs best-effort configfs-safe rollback (same order as `teardown_vkms_device_at`) before returning `Err` with actionable context (mentioning `sudo` / permissions when `PermissionDenied`).
- `pub fn teardown_vkms_device_at(configfs_vkms_root: &Path, device_name: &str) -> anyhow::Result<()>`
  - Validates `device_name` (same strict ASCII identifier check), verifies `<root>/<device_name>` exists, writes `"0\n"` to `enabled` if present, unlinks the 3 symlinks (`connectors/connector0/possible_encoders/encoder0`, `encoders/encoder0/possible_crtcs/crtc0`, `planes/plane0/possible_crtcs/crtc0`), removes user-created item groups (`connector0`, `encoder0`, `crtc0`, `plane0`) cleanly, treats removal of kernel-owned attribute files (`enabled`, `type`) and kernel default groups (`possible_encoders`, `possible_crtcs`, `connectors`, `encoders`, `crtcs`, `planes`) as best-effort (ignoring `NotFound` / `PermissionDenied` / `EINVAL` so real Linux configfs and synthetic tempdirs both succeed), and requires `fs::remove_dir(&device_dir)` to succeed.
- `#[cfg(target_os = "linux")] pub fn provision_vkms_device(config: &VirtualDisplayConfig) -> anyhow::Result<VirtualDisplayHandle>`
  - Verifies `/sys/module/vkms` and `/sys/kernel/config/vkms` exist (returning actionable `modprobe vkms` / `mount -t configfs` diagnostics if missing) and delegates to `provision_vkms_device_at(Path::new("/sys/kernel/config/vkms"), config)`.
- `#[cfg(target_os = "linux")] pub fn teardown_vkms_device(device_name: &str) -> anyhow::Result<()>`
  - Delegates to `teardown_vkms_device_at(Path::new("/sys/kernel/config/vkms"), device_name)`.

### §2.2 `perigee-host` Resize Validation, Topology Diff, & `FrameCapturer` (`crates/perigee-host/src/backends/mod.rs`, `windows.rs`)

- `pub fn validate_and_normalize_resize_request(width: u32, height: u32, scale_factor: f32) -> anyhow::Result<(u32, u32, f32)>`
  - Rejects `width < MIN_RESIZE_WIDTH || width > MAX_RESIZE_WIDTH` or `height < MIN_RESIZE_HEIGHT || height > MAX_RESIZE_HEIGHT`.
  - Normalizes `scale_factor`: if `!scale_factor.is_finite() || scale_factor <= 0.0`, defaults to `1.0`; otherwise clamps to `MIN_RESIZE_SCALE_FACTOR..=MAX_RESIZE_SCALE_FACTOR`.
- `pub fn diff_monitor_layouts(previous: &[MonitorInfo], current: &[MonitorInfo]) -> Vec<TopologyMessage>`
  - Emits `TopologyMessage::DisplayRemoved { monitor_id }` for each monitor ID present in `previous` and absent in `current` (in `previous` order).
  - Emits `TopologyMessage::DisplayAdded(monitor.clone())` for each monitor ID present in `current` and absent in `previous` (in `current` order).
  - Emits `TopologyMessage::DisplayLayout { monitors: current.to_vec() }` whenever `previous != current` (including first publish when `previous` is empty and `current` is non-empty, or when geometry/scale/primary changed on existing monitors).
  - Returns empty `Vec` when `previous == current`.
- Defaulted trait method on `FrameCapturer` (so existing mocks compile untouched):
  ```rust
  fn apply_resize_request(
      &mut self,
      _monitor_id: u32,
      _width: u32,
      _height: u32,
      _scale_factor: f32,
  ) -> Result<ResizeOutcome> {
      Ok(ResizeOutcome::Unsupported(format!(
          "{:?} backend does not support dynamic display resize",
          self.backend_type()
      )))
  }
  ```
- In `backends/windows.rs`:
  - `pub fn select_best_win32_display_mode(modes: &[Win32DisplayMode], target_width: u32, target_height: u32) -> Option<Win32DisplayMode>`
    - Filters `bits_per_pel == 32` and exact `(width == target_width && height == target_height)`, selecting the mode with highest `refresh_rate_hz` (deterministic tie-break). Returns `None` if no exact 32-bpp match exists.
  - `WindowsDxgiCapturer::apply_resize_request`:
    - Validates via `validate_and_normalize_resize_request`.
    - When `!self.live_mode` (or on non-Windows targets), returns `Ok(ResizeOutcome::Unsupported(...))` without invoking any live Win32 display API (`BUG-0107` invariant).
    - On `#[cfg(target_os = "windows")]` when `self.live_mode == true`, resolves the target output's Win32 GDI device name (`DXGI_OUTPUT_DESC::DeviceName`), enumerates modes with `EnumDisplaySettingsW`, selects an exact match via `select_best_win32_display_mode`, applies non-persistently with `ChangeDisplaySettingsExW(..., CDS_TYPE(0), None)`, clears `self.live_session = None` so the next capture re-acquires DXGI duplication at the new resolution, updates `self.surface` dimensions, `self.refresh_rate_hz`, and `self.scale_factor` alongside refreshing `self.monitors`, and returns `Ok(ResizeOutcome::Applied(self.monitors.clone()))` (or `Ok(ResizeOutcome::Unsupported(...))` when no matching mode exists).

### §2.3 `perigee-host` `StandInCapturer` & `HostSessionEngine` (`crates/perigee-host/src/daemon.rs`)

- `StandInCapturer` gains `scale_factor: f32` (default `1.0`, reported in `enumerate_monitors`) and implements `FrameCapturer::apply_resize_request`:
  - Calls `validate_and_normalize_resize_request`, clamps `(width, height)` to `(STANDIN_MAX_RESIZE_WIDTH, STANDIN_MAX_RESIZE_HEIGHT)` so raw BGRA fits within `MAX_WIRE_FRAME_BYTES`, updates `self.width`, `self.height`, `self.scale_factor`, and returns `Ok(ResizeOutcome::Applied(self.enumerate_monitors()?))`.
- `HostSessionEngine`:
  - Holds a non-blocking latest-wins pending resize slot (`Arc<std::sync::Mutex<Option<PendingResizeRequest>>>`).
  - `handle_incoming_wire_message` handles `WireMessage::Topology(TopologyMessage::ResizeRequest { monitor_id, width, height, scale_factor })`: validates via `validate_and_normalize_resize_request` (logging invalid requests at `warn` without failing the session) and stores latest-wins into the pending resize slot without ever awaiting `self.capturer.lock()`.
  - `run_capture_loop_with_video`:
    - Before entering the capture loop, queries `capturer.enumerate_monitors()` (via `spawn_blocking`) and if non-empty publishes initial `TopologyMessage::DisplayLayout { monitors }` on `outgoing_tx` and records `last_sent_monitors`.
    - At the top of each capture iteration, drains the pending resize slot (if any), invokes `capturer.apply_resize_request(...)` inside `spawn_blocking` (cancellable on `stop_rx`), and on `ResizeOutcome::Applied(monitors)`: sets `force_keyframe.store(true, Ordering::SeqCst)`, invokes `layout_sink` (if configured on `HostSessionEngine`), and sends every message from `diff_monitor_layouts(&last_sent_monitors, &monitors)` over `outgoing_tx`, updating `last_sent_monitors = monitors`.
    - Also checks if `enumerate_monitors()` changed after frame capture (e.g., worker hotplug/layout updates) and publishes `diff_monitor_layouts` when non-empty.
    - Note: `HostSessionEngine` also stores `layout_sink: Option<crate::backends::LayoutSink>` (populated when `build_live_media` / `build_follow_seat_media` configures an injector layout sink) so resize outcomes refresh input coordinate layouts immediately.

### §2.4 `perigee-client` Topology & Resize APIs (`crates/perigee-client/src/session.rs`, `connect.rs`, `window.rs`)

In `crates/perigee-client/src/session.rs`:
- `ClientSessionPipeline` keeps the existing 4-tuple return signatures of `spawn` and `spawn_with_channel_manager` unchanged (preserving all 13 existing callers) and adds:
  - Internal `topology_tx: watch::Sender<Vec<MonitorInfo>>` (initialized to `Vec::new()`).
  - `pub fn subscribe_topology(&self) -> watch::Receiver<Vec<MonitorInfo>>`
  - `pub fn monitors(&self) -> Vec<MonitorInfo>`
  - `pub async fn send_resize_request(&self, monitor_id: u32, width: u32, height: u32, scale_factor: f32) -> Result<()>`
  - `pub fn try_send_resize_request(&self, monitor_id: u32, width: u32, height: u32, scale_factor: f32) -> bool`
- `demux_loop` `WireMessage::Topology(topology)` arm updates `topology_tx` via a pure helper `apply_topology_message(monitors: &mut Vec<MonitorInfo>, msg: &TopologyMessage) -> bool`:
  - `DisplayLayout { monitors: next }` -> replaces list (`*monitors = next.clone()`, returns `true` if changed).
  - `DisplayAdded(info)` -> replaces existing entry with same `monitor_id` or pushes `info` (`true`).
  - `DisplayRemoved { monitor_id }` -> retains `m.monitor_id != *monitor_id` (returns `true` if any removed).
  - `ResizeRequest { .. }` -> ignored on client (`false`).

In `crates/perigee-client/src/connect.rs`:
- `ClientSession` adds delegating methods (no breaking field removals):
  - `pub fn subscribe_topology(&self) -> watch::Receiver<Vec<MonitorInfo>>`
  - `pub fn monitors(&self) -> Vec<MonitorInfo>`
  - `pub async fn send_resize_request(&self, monitor_id: u32, width: u32, height: u32, scale_factor: f32) -> Result<()>`
  - `pub fn try_send_resize_request(&self, monitor_id: u32, width: u32, height: u32, scale_factor: f32) -> bool`

In `crates/perigee-client/src/window.rs`:
- Keep existing `ViewerEventLoop::{run_viewer_window, run_viewer_window_with_status}` and free functions `run_viewer_window` / `run_viewer_window_with_status` unchanged as thin wrappers delegating to:
  - `ViewerEventLoop::run_viewer_window_with_channels(&mut self, config: ViewerWindowConfig, frame_rx: mpsc::Receiver<DecodedFrameSurface>, input_tx: mpsc::Sender<InputEvent>, shutdown_tx: watch::Sender<bool>, channels: ViewerSessionChannels) -> Result<()>`
  - `pub fn run_viewer_window_with_channels(config: ViewerWindowConfig, frame_rx: mpsc::Receiver<DecodedFrameSurface>, input_tx: mpsc::Sender<InputEvent>, shutdown_tx: watch::Sender<bool>, channels: ViewerSessionChannels) -> Result<()>`
- `ViewerViewportState` behavior:
  - Sanitizes `scale_factor: f64` -> `f32`: if `!scale.is_finite() || scale <= 0.0`, uses `1.0_f32`; clamps to `0.5..=4.0`.
  - Tracks `active_monitor_id: u32`: primary monitor's `monitor_id` from `topology_rx` if present, else first monitor's `monitor_id`, else `0`.
  - When `scaling_mode == ViewerScalingMode::Native`:
    - On non-zero resize (`Resized`), `ScaleFactorChanged`, or initial non-zero viewport on `resumed`, schedules `pending_resize` due at `now + RESIZE_REQUEST_DEBOUNCE` (or immediately on initial connect / reconnect transition from `Reconnecting` -> `Connected`).
    - On zero-size / minimized (`width == 0 || height == 0`), clears `pending_resize` and never emits a `ResizeRequest`.
    - Flushes due `pending_resize` in `about_to_wait` via `resize_tx.try_send(...)`, deduplicating against `last_sent_resize: Option<(u32, u32, u32, u32)>` (where scale is quantized as `(scale_factor * 1000.0).round() as u32`).
    - On reconnect (`ViewerConnectionState::Reconnecting { .. }` -> `ViewerConnectionState::Connected`), clears `last_sent_resize` and schedules immediate re-sync if viewport is non-minimized.
    - When `scaling_mode == ViewerScalingMode::Letterbox`, never schedules or emits `ViewerResizeCommand`.
  - `compute_letterbox_viewport` and `map_surface_point_to_frame` remain active in both modes so rendering and input mapping stay exact while remote resize catches up or if the host reports `ResizeOutcome::Unsupported`.

---

## §3 Schemas, CLI Flags & User-Visible Strings

### §3.1 `perigee-host` CLI (`crates/perigee-host/src/host.rs`)
- New `HostTool` variants:
  - `VirtualDisplayCreate { name: String, width: u32, height: u32, refresh_rate_hz: u32 }`
  - `VirtualDisplayRemove { name: String }`
- CLI subcommands:
  - `perigee-host virtual-display create [--name <name>] [--width <w>] [--height <h>] [--refresh <hz>]`
    - Defaults: `--name perigee0`, `--width 1920`, `--height 1080`, `--refresh 60`.
    - On Linux: invokes `provision_vkms_device(&config)` and prints summary containing device name, path, and resolution (`virtual-display created: <name> at <path> (<w>x<h>@<hz>Hz)`).
    - On non-Linux: returns `Err` with clear message explaining Linux `vkms` configfs requirement (and Windows IddCx / macOS notes).
  - `perigee-host virtual-display remove [--name <name>]`
    - Default: `--name perigee0`.
    - On Linux: invokes `teardown_vkms_device(&name)` and prints `virtual-display removed: <name>`.
    - On non-Linux: returns `Err` with clear unsupported-platform message.
- Update `HOST_USAGE` to document `virtual-display create|remove`.

### §3.2 `perigee-cli` CLI (`crates/perigee-cli/src/lib.rs`, `crates/perigee-cli/src/main.rs`)
- `ConnectArgs` adds `pub scaling_mode: Option<ScalingMode>` (`--scaling <letterbox|native>`).
- `ProfileCommand::Add` adds `scaling_mode: ScalingMode` (`--scaling <letterbox|native>`, default `ScalingMode::Letterbox`).
- `ProfileCommand::Edit` adds `scaling_mode: Option<ScalingMode>` (`--scaling <letterbox|native>`).
- `ResolvedConnectTarget` adds `pub scaling_mode: ScalingMode` (CLI `--scaling` overrides saved profile's `scaling_mode`, defaulting to `ScalingMode::Letterbox` for ad-hoc targets).
- `USAGE` documents `--scaling <letterbox|native>` on `connect`, `profile add`, and `profile edit`.
- `run_connect_window` wires `scaling_mode`, `resize_tx` forwarder (surviving reconnects by forwarding `ViewerResizeCommand` to the active `ClientSession::try_send_resize_request`), and `topology_rx` forwarder (re-subscribing on reconnect) into `run_viewer_window_with_channels`.

### §3.3 `perigee-tui` UI & Forms (`crates/perigee-tui/src/forms.rs`, `ui.rs`, `runner.rs`)
- `ProfileFormField` adds `ScalingMode` as the 6th field **after** `AutoReconnect` (`FriendlyName -> HostAddress -> GroupName -> VpnBinding -> AutoReconnect -> ScalingMode`), preserving existing Tab indices for fields 1–5 (`app.rs:1013-1026`).
- `ProfileFormState` adds `pub scaling_mode: ScalingMode` (default `ScalingMode::Letterbox`; toggled via `Space`, `Left`, or `Right` when `active_field == ProfileFormField::ScalingMode`; displayed as `[LETTERBOX]` / `[NATIVE]` in `render_profile_form_modal`).
- `render_profile_form_modal` adjusts height from `14` to `15` (`centered_rect(area, 68, 15)`), keeping full visibility with zero clipping at `MIN_TUI_WIDTH x MIN_TUI_HEIGHT` (`60x18`).
- `render_details_wide` adds `"Scaling: "` (`Letterbox` / `Native`) to `full_lines`; `compact_lines` stays strictly 6 rows (adding `  Scale: ...` only if width permits, or keeping `Local Node Key:` unclipped across `84x18..24`).
- `LiveSessionLauncher::launch` maps `request.profile.scaling_mode` -> `ViewerScalingMode`, spawns active-session resize & topology forwarders across reconnects, and calls `event_loop.run_viewer_window_with_channels(...)`.

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero Dependency / Lockfile Drift:** No step modifies any `Cargo.toml` or `Cargo.lock`. Every cargo invocation uses `--locked`.
2. **`.rocket/` Component Boundaries:**
   - `perigee_common` owns `ScalingMode` + `ConnectionProfile` (zero internal crate deps).
   - `perigee_protocol` owns wire `TopologyMessage` / `MonitorInfo` (zero wire breaking changes).
   - `perigee_host` owns `headless.rs`, `FrameCapturer::apply_resize_request`, `WindowsDxgiCapturer` mode switching, `HostSessionEngine` topology streaming & `ResizeRequest` handling, and `virtual-display` CLI.
   - `perigee_client` owns `ClientSessionPipeline`/`ClientSession` topology & resize APIs and `ViewerViewportState`/`ViewerEventLoop` debounced scaling (no dep on `perigee-common`).
   - `perigee_cli` owns CLI `--scaling`, viewer reconnect resize/topology bridge, and end-to-end loopback tests.
   - `perigee_tui` (sub-component of `perigee_cli`) owns TUI profile scaling field, details display, and `LiveSessionLauncher` scaling/topology handoff.
3. **Non-Blocking Hot Paths:** `HostSessionEngine::handle_incoming_wire_message` never blocks on `self.capturer.lock()`; `ViewerApp` never blocks the `winit` event loop on `resize_tx` (`try_send` only).
4. **Physical Hardware Safety:** Unit tests never mutate `/sys/kernel/config/vkms` or call live Win32 `ChangeDisplaySettingsExW` (`live_mode == false` guard in `WindowsDxgiCapturer`, temp-dir path injection in `headless.rs`). Live Windows `ChangeDisplaySettingsExW` uses non-persistent `CDS_TYPE(0)` (reverts cleanly on reboot).
5. **Honest Platform Scope (Explicit Non-Drops / Constraints):**
   - Linux `cosmic-comp` KMS lacks native virtual-output/custom-mode creation (`docs/headless-vkms-spike.md:133-135`) and COSMIC libs / `wayland-protocols-wlr` are prohibited/unplanned; live Wayland capturers return `ResizeOutcome::Unsupported` cleanly while `perigee-host virtual-display create|remove` manages Linux `vkms` configfs virtual connectors.
   - Windows headless virtual displays require an out-of-tree signed kernel IddCx driver or EDID dummy plug; `WindowsDxgiCapturer::apply_resize_request` dynamically switches matching modes via `ChangeDisplaySettingsExW`.
   - macOS live capture/virtual display remains deferred to `FEAT-0009`.
   - Windows `follow-seat` (`WindowsWorkerCapturer` Session-0 -> console worker stdin resize forwarding) is not added in Phase 20 (live Windows `--media live` supports `ChangeDisplaySettingsExW` directly; `WindowsWorkerCapturer` returns `ResizeOutcome::Unsupported` cleanly, and follow-seat resize forwarding can be added as a focused follow-up if needed).
6. **Nebulous Lifecycle Stage:** Remains in `production` (no stage transition yet; `TASK-0233` `v0.1.0-rc1` cut and `production -> post_production` remain held until `[USER] 20H` live verification completes).

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `FEAT-0008` | `§1.1`, `§1.2` | `STEP 20A` |
| `FEAT-0008` | `§1.3`, `§2.1`, `§2.2` | `STEP 20B` |
| `FEAT-0008` | `§1.3`, `§2.3`, `§3.1` | `STEP 20C` |
| `FEAT-0008` | `§2.4` (`session.rs`, `connect.rs`) | `STEP 20D` |
| `FEAT-0008` | `§1.4`, `§2.4` (`window.rs`) | `STEP 20E` |
| `FEAT-0008` | `§3.2`, `§4` (loopback proof) | `STEP 20F` |
| `FEAT-0008` | `§3.3` | `STEP 20G` |
| `FEAT-0008`, `BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010` | `§4` (CI + live Linux `vkms` / Windows WTS & native scaling verification) | `[USER] 20H` (`USER_STEPS.md`) |
