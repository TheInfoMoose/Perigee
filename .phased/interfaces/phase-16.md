# Phase 16 Authoritative Interface Reference

**Phase goal:** Close Phase 15's cross-platform CI and `ProfileStore` follow-ups (`BUG-0096`, `BUG-0097`, `BUG-0098`, `TASK-0067`), prune unused workspace dependencies and retire dead stand-in Linux capture/input modules (`TASK-0173`), make Linux compressed video (`AV1` VA-API/SW) the mandatory default for live and follow-seat sessions while retiring `RawVideoEncoder` from live paths (`BUG-0071`, `TASK-0103`), harden the `perigee-client` `wgpu` + `winit` viewport and multi-attempt reconnect loopback test (`BUG-0070`, `TASK-0201`), update stale documentation and crate docstrings (`TASK-0174`), and complete operator CI + live Wayland verification.
**Scope:** `Cargo.toml`, `Cargo.lock`, `crates/perigee-common`, `crates/perigee-host`, `crates/perigee-client`, `crates/perigee-cli`, `README.md`, `.rocket/components/perigee_host.toml` (`.rocket/` components: `perigee_common`, `perigee_host`, `perigee_client`, `perigee_cli`, `docs_and_scripts`).

---

## §1 `ProfileStore` Trimmed-ID Normalization (`perigee-common`)

Applies to `crates/perigee-common/src/store.rs` (`BUG-0096`):

1. **Canonical trimmed ID matching on `set_favorite` and `remove`:**
   - `ProfileStore::load(&self) -> Result<ProfileCatalog, ProfileStoreError>` already normalizes `catalog.favorite_ids` via `normalize_favorite_ids(&catalog.profiles, &catalog.favorite_ids)`, which stores trimmed IDs.
   - `ProfileStore::set_favorite(&self, id: &str, is_favorite: bool) -> Result<bool, ProfileStoreError>` MUST compute `canonical_id = profile.id.trim().to_string()` (never untrimmed `profile.id.clone()`), compare against `fav.trim() == canonical_id` when checking/retaining entries in `catalog.favorite_ids`, and push trimmed `canonical_id` when `is_favorite == true`.
   - `ProfileStore::remove(&self, id_or_name: &str) -> Result<ConnectionProfile, ProfileStoreError>` MUST remove favorite entries matching `removed.id.trim()` (`catalog.favorite_ids.retain(|fav| fav.trim() != removed.id.trim())`).
   - Subsequent `self.save(&catalog)` continues to normalize and trim all stored `profiles` and `favorite_ids` atomically.
2. **Error contract unchanged:** Unknown/blank IDs continue returning `Err(ProfileStoreError::NotFound(...))`.

---

## §2 Cross-Platform Cargo Features, Dependency Pruning & Retired Linux Stand-In Modules

Applies to `Cargo.toml`, `Cargo.lock`, `crates/perigee-host/Cargo.toml`, `crates/perigee-host/src/`, and `.rocket/components/perigee_host.toml` (`BUG-0097`, `BUG-0098`, `TASK-0173`):

### §2.1 Required Platform Features (`Cargo.toml`)
- `windows = { version = "0.62.2", features = [...] }`:
  - Must include `"Win32_Graphics_Gdi"` alongside existing features (`Win32_Foundation`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D11`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_Media_Audio`, `Win32_Networking_WinSock`, `Win32_System_Services`) so `IDXGIOutput::GetDesc` compiles on `windows-latest` (`BUG-0097`).
- macOS `objc2-*` crates (`0.3.2`) in `[workspace.dependencies]` (`BUG-0098`):
  - `objc2-foundation = { version = "0.3.2", default-features = false, features = ["std", "NSObject"] }`
  - `objc2-core-foundation = { version = "0.3.2", default-features = false, features = ["std", "CFCGTypes"] }`
  - `objc2-core-graphics = { version = "0.3.2", default-features = false, features = ["std", "CGDirectDisplay"] }`
  - `objc2-io-surface = { version = "0.3.2", default-features = false, features = ["std"] }`
  - `objc2-metal = { version = "0.3.2", default-features = false, features = ["std", "MTLPixelFormat"] }`
  - `objc2-quartz-core = { version = "0.3.2", default-features = false, features = ["std", "CALayer", "CAMetalLayer"] }`

### §2.2 Unused Workspace Dependencies to Prune (`TASK-0173`)
- **Step 16B removes these 19 external crates** from root `[workspace.dependencies]` (zero references in any `crates/*/Cargo.toml`, including `[dev-dependencies]`):
  - `smithay-client-toolkit`, `wayland-backend`, `calloop`, `drm`, `input`, `libseat`, `udev`, `windows-sys`, `rav1e`, `quinn-proto`, `ed25519-dalek`, `aes-gcm`, `base64`, `hex`, `keyring-core`, `sysinfo`, `futures`, `async-trait`, `walkdir`.
- **Step 16C removes these 3 Linux stand-in crates** from `crates/perigee-host/Cargo.toml` and root `[workspace.dependencies]` (and updates `Cargo.lock` offline):
  - `wayland-protocols-wlr`, `x11rb`, `xkbcommon`.
- **Must be preserved in root `[workspace.dependencies]`:**
  - All 9 internal workspace crates (`perigee-common`, `perigee-protocol`, `perigee-snapshots`, `perigee-link`, `perigee-net`, `perigee-channels`, `perigee-client`, `perigee-host`, `perigee-cli`).
  - `tempfile` (actively used by `crates/perigee-link/Cargo.toml` `[dev-dependencies]`).
  - Phase 18 TUI dependencies pre-staged in Phase 15: `ratatui` and `crossterm`.

### §2.3 Retired Linux Stand-In Modules & Preserved Shared Exports (`perigee-host`)
- **Deleted files:**
  - `crates/perigee-host/src/backends/linux_capture.rs` (dead `WaylandDmabufCapturer`, `X11ShmCapturer`, `LinuxCaptureController`, `DmaBufPlaneDescriptor`, `GbmDmabufSurface`, `default_linear_drm_modifier`).
  - `crates/perigee-host/src/backends/linux_input.rs` (dead `WaylandVirtualInputInjector`, `X11XTestInputInjector`, `LinuxInputController`, `X11_BUTTON_*`, `XKB_EVDEV_OFFSET`, `encode_xkb_modifiers_mask`, `evdev_to_x11_keycode`, `mouse_button_to_x11_detail`, and the unused Wayland/X11-only fields `wl_x`/`wl_y`/`wl_x_extent`/`wl_y_extent`/`x11_root_x`/`x11_root_y` on `NormalizedPointerCoords`).
- **Relocated live shared capture types (unconditional in `crates/perigee-host/src/backends/mod.rs`, re-exported at `perigee_host::backends` and `perigee_host`):**
  - `pub trait FrameCapturer: Send + Sync { fn backend_type(&self) -> CaptureBackendType; fn is_live_display(&self) -> bool; fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>>; fn capture_next_frame(&mut self) -> Result<CapturedFrame>; }`
  - `pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");`
  - `pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");`
  - `pub const DRM_FORMAT_XBGR8888: u32 = u32::from_le_bytes(*b"XB24");`
  - `pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");`
  - `pub const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");`
  - `pub fn map_drm_fourcc_to_pixel_format(fourcc: u32) -> Option<PixelFormat>`
- **Relocated pure-Rust evdev translation helpers (new unconditional `crates/perigee-host/src/backends/evdev.rs`, re-exported at `perigee_host::backends` and `perigee_host`):**
  - `pub const EVDEV_BTN_LEFT: u32 = 0x110;`
  - `pub const EVDEV_BTN_RIGHT: u32 = 0x111;`
  - `pub const EVDEV_BTN_MIDDLE: u32 = 0x112;`
  - `pub const EVDEV_BTN_SIDE: u32 = 0x113;`
  - `pub const EVDEV_BTN_EXTRA: u32 = 0x114;`
  - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct NormalizedPointerCoords { pub norm_x: f64, pub norm_y: f64, pub pixel_x: u32, pub pixel_y: u32 }`
  - `pub fn normalize_pointer_coordinates(x: f64, y: f64, is_absolute: bool, screen_width: u32, screen_height: u32) -> Result<NormalizedPointerCoords>`
  - `pub fn translate_key_to_evdev_scancode(key_code: u32, scancode: u32) -> u32` (pure Rust Unicode/X11 keysym bitmask `(key_code & 0xff00_0000) == 0x0100_0000` -> `key_code & 0x00ff_ffff`, zero `xkbcommon` dependency)
  - `pub fn mouse_button_to_evdev(button: MouseButtonCode) -> u32`
- **Removed dead host plumbing:**
  - Remove `HostSessionEngine::build_frame_capturer` (zero callers) from `crates/perigee-host/src/daemon.rs`.
  - Remove `linux_controller: Option<LinuxInputController>` from `NativeInputInjector` in `crates/perigee-host/src/lib.rs`; for `CaptureBackendType::WaylandPipeWire | CaptureBackendType::X11Fallback`, `NativeInputInjector::inject_input` handles stand-in events without spawning `LinuxInputController` (real Linux live/follow-seat sessions use `UinputInjector` directly).
- **Rocket Bench manifest sync:** Update `files` in `.rocket/components/perigee_host.toml` to replace `linux_capture.rs` and `linux_input.rs` with `crates/perigee-host/src/backends/evdev.rs`, preserving all parent/child edges and zero `rktb audit --strict` errors or `HierarchyDrift` warnings.

---

## §3 Linux Live Compressed Video Default & `RawVideoEncoder` Retirement (`perigee-host`, `perigee-cli`)

Applies to `crates/perigee-host/src/{lib.rs,host.rs,daemon.rs,backends/worker.rs,backends/broker.rs}` and `crates/perigee-cli/src/lib.rs` (`BUG-0071`, `TASK-0103`):

### §3.1 `HostCodec` & `HostOptions` Codec Resolution Rules
- `HostCodec` (`crates/perigee-host/src/lib.rs`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub enum HostCodec { Raw, #[default] Av1 }` (`Av1` is the default codec variant).
- `HostOptions::default()` (`crates/perigee-host/src/host.rs`):
  - Keeps `media: MediaMode::StandIn` and `codec: HostCodec::Raw` so offline unit and cross-platform loopback tests on Linux, Windows, and macOS continue using `StandIn` + `RawVideoEncoder` without touching real screens or requiring GStreamer on Windows/macOS.
- **CLI & Env parsing (`parse_host_args`, `resolve_host_command`, `HostOptions::from_env_with`, and `perigee-cli`'s `resolve_cli_command`):**
  - Track whether `--codec` (in `parse_host_args`) or `PERIGEE_CODEC` (in `resolve_host_command`, which reads env via `get`) was explicitly provided, rather than inferring from `HostOptions::default().codec`:
    - When resolved `media` is `MediaMode::Live` or `MediaMode::FollowSeat`:
      - If neither `--codec` nor `PERIGEE_CODEC` was explicitly specified → resolve `opts.codec = HostCodec::Av1`.
      - If `--codec raw` or `PERIGEE_CODEC=raw` was explicitly specified (and not overridden to `av1` by a later `--codec av1` CLI flag) → return `Err` with message stating that `raw` codec is stand-in only and live/follow-seat sessions require compressed video (`--codec av1`).
    - When resolved `media` is `MediaMode::StandIn`:
      - If no explicit codec was set → `HostCodec::Raw` (preserving offline unit/loopback fixture behavior).
      - Explicit `--codec raw` or `--codec av1` (or `PERIGEE_CODEC`) is accepted (`StandIn + Av1` remains valid on Linux for AV1 loopback testing and still fails with the existing explicit message on non-Linux).
  - In `crates/perigee-cli/src/lib.rs`: update `resolve_cli_command` so `perigee host ...` runs delegate to `perigee_host::resolve_host_command(&args[1..], get)` (instead of calling `parse_cli_args(args, HostOptions::from_env_with(get)?)`), ensuring `PERIGEE_CODEC=raw perigee host --media follow-seat` is rejected identically to `perigee-host`.
- **Help text (`HOST_USAGE` in `crates/perigee-host/src/host.rs` and `USAGE` in `crates/perigee-cli/src/lib.rs`):**
  - Document `--codec <raw|av1>` / `PERIGEE_CODEC` as `av1` default for `live`/`follow-seat`, with `raw` restricted to `standin` test fixtures.

### §3.2 Live / Follow-Seat Engine, Worker & Broker Retirement of `RawVideoEncoder`
- `HostSessionEngine` (`crates/perigee-host/src/daemon.rs`):
  - `PerigeeHostDaemon::new()` and `HostSessionEngine::new()` keep `HostCodec::Raw` for `MediaMode::StandIn`.
  - `HostSessionEngine::with_media(..., media: MediaMode)` selects `HostCodec::Raw` for `MediaMode::StandIn` and `HostCodec::Av1` for `MediaMode::Live | MediaMode::FollowSeat`.
  - In `HostSessionEngine::with_session_options` (reached via `with_media_and_codec`, `with_media_codec_and_output`, `with_media_codec_output_and_capture_mode`, and `PerigeeHostDaemon`) and `build_live_encoder` on Linux: reject `HostCodec::Raw` whenever `media` is `MediaMode::Live | MediaMode::FollowSeat` with an explicit error (`RawVideoEncoder is retired from live/follow-seat sessions; use HostCodec::Av1`); retire `RawVideoEncoder` from `build_live_encoder` so live/follow-seat always instantiates `GstreamerAv1Encoder` (`VideoCodec::AV1`, `enable_hardware_accel = true`, `target_fps = LIVE_AV1_FPS` = `30`).
- `capture-worker` (`crates/perigee-host/src/host.rs`):
  - `parse_capture_worker_args`: defaults `codec = HostCodec::Av1`; rejects `--codec raw` with an error (stating live capture workers require compressed video / `av1`).
- `WorkerCommand` & `WorkerCapturer` (`crates/perigee-host/src/backends/worker.rs`):
  - `WorkerCommand::build` / `build_with_mode` and `WorkerCapturer::with_loginctl` default `codec = HostCodec::Av1` (passing `--codec av1`).
  - `WorkerCapturer::enumerate_monitors` reports `refresh_rate_hz: crate::daemon::LIVE_AV1_FPS` (`30`) rather than hardcoded `10`.
- `CaptureBroker` (`crates/perigee-host/src/backends/broker.rs`):
  - `parse_spawn_request`: 2-token `"SPAWN <output> <mode>"` defaults `codec = HostCodec::Av1`; 3-token `"SPAWN <output> <mode> av1"` yields `HostCodec::Av1`; `"SPAWN <output> <mode> raw"` is rejected with `Err` (never spawns a 10 FPS raw worker).

---

## §4 Client `wgpu` + `winit` Viewport Hardening & Multi-Attempt Reconnect (`perigee-client`, `perigee-cli`)

Applies to `crates/perigee-client/src/{window.rs,lib.rs}` and `crates/perigee-cli/src/main.rs`, `crates/perigee-cli/tests/loopback.rs` (`BUG-0070`, `TASK-0201`):

### §4.1 Public Types & Functions (`crates/perigee-client/src/window.rs`, re-exported at `perigee_client`)
- `#[derive(Debug, Clone, PartialEq, Eq, Default)] pub enum ViewerConnectionState`:
  - `#[default] Connected`
  - `Reconnecting { attempt: u32 }`
  - `Disconnected { reason: String }`
- `#[derive(Debug, Clone, Copy, PartialEq, Default)] pub struct ViewerTelemetry`:
  - `pub frames_received: u64`
  - `pub frames_presented: u64`
  - `pub frames_dropped_in_queue: u64`
  - `pub surface_recoveries: u64`
  - `pub input_events_sent: u64`
  - `pub input_events_dropped: u64`
  - `pub last_fps: f32`
- `pub fn format_window_title(base_title: &str, frame_size: Option<(u32, u32)>) -> String`:
  - Preserved signature and output for `ViewerConnectionState::Connected` (`"{base_title} ({w}x{h})"` or `"{base_title}"`).
- `pub fn format_window_title_with_state(base_title: &str, frame_size: Option<(u32, u32)>, state: &ViewerConnectionState) -> String`:
  - `Connected` → identical to `format_window_title(base_title, frame_size)`.
  - `Reconnecting { attempt }` → appends `" [Reconnecting #N]"` (e.g. `"Perigee - host (1920x1080) [Reconnecting #2]"` or `"Perigee - host [Reconnecting #1]"`).
  - `Disconnected { .. }` → appends `" [Disconnected]"`.
- `pub fn run_viewer_window(config: ViewerWindowConfig, frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>, input_tx: tokio::sync::mpsc::Sender<InputEvent>, shutdown_tx: tokio::sync::watch::Sender<bool>) -> Result<()>`:
  - Preserved signature; delegates to `run_viewer_window_with_status(..., None)`.
- `pub fn run_viewer_window_with_status(config: ViewerWindowConfig, frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>, input_tx: tokio::sync::mpsc::Sender<InputEvent>, shutdown_tx: tokio::sync::watch::Sender<bool>, status_rx: Option<tokio::sync::watch::Receiver<ViewerConnectionState>>) -> Result<()>`.

### §4.2 Viewport Hardening Invariants (`crates/perigee-client/src/window.rs`)
1. **Zero-size / minimized surface guard:**
   - Track `is_minimized: bool` (and current physical surface size) in `GpuState` / viewport state.
   - On `WindowEvent::Resized(size)` with `size.width == 0 || size.height == 0`: set `is_minimized = true` and do not call `surface.configure(...)` or `surface.get_current_texture()` while minimized.
   - On subsequent non-zero `Resized(w, h)`: clear `is_minimized = false`, update `surface_config`, reconfigure, and request redraw.
2. **DPI / `ScaleFactorChanged` handling:**
   - Handle `WindowEvent::ScaleFactorChanged` by querying `window.inner_size()`; if zero, mark minimized; otherwise update `surface_config` if changed, reconfigure, and request redraw.
3. **Live-size `Lost` / `Outdated` surface recovery:**
   - On `wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated` (via `classify_surface_recovery`) in `render()`, increment `telemetry.surface_recoveries`, re-query `window.inner_size()`, mark minimized and skip if zero, otherwise update `surface_config.width`/`height` to the live physical size, call `surface.configure(...)`, and call `window.request_redraw()`.
4. **Focus-loss modifier reset (`BUG-0070`):**
   - Handle `WindowEvent::Focused(false)` by clearing `modifiers = ModifiersState::empty()` so focus changes never leave stuck Ctrl/Alt/Shift modifiers.
5. **Frame backlog accounting & telemetry:**
   - In `drain_latest_frame()`, every queued frame superseded by a newer frame increments `telemetry.frames_dropped_in_queue`; every received frame increments `telemetry.frames_received`.
   - Each successfully presented frame increments `telemetry.frames_presented` and updates a 1-second rolling `last_fps`.
   - Every `input_tx.try_send(...)` increments `input_events_sent` on `Ok` and `input_events_dropped` on `Err`.
   - Log a periodic `debug!` summary (e.g., every 5 s while frames arrive) and a final `debug!` summary on viewer exit.
6. **Clean disconnect & reconnect status title updates:**
   - Poll `status_rx` in `about_to_wait` and `RedrawRequested`: whenever `ViewerConnectionState` changes, update `window.set_title(&format_window_title_with_state(...))`.
   - In `crates/perigee-cli/src/main.rs` (`run_connect_window`): create a `watch::channel(ViewerConnectionState::Connected)`, pass `Some(viewer_status_rx)` to `run_viewer_window_with_status`, send `Reconnecting { attempt }` when `SessionState::Reconnecting { attempt, .. }` is observed, send `Connected` upon successful reconnect, and send `Disconnected { reason }` before dropping `window_video_tx`.
7. **Headless state-machine tests:**
   - Factor pure event/state transition logic (resize/minimize, scale factor, focus-loss modifier reset, pointer mapping, exit chord, frame drain + drop telemetry, connection-state title updates) into testable helper(s) exercised by unit tests without a display or GPU.

### §4.3 Multi-Attempt Reconnect Loopback Test (`crates/perigee-cli/tests/loopback.rs`, `TASK-0201`)
- Update `test_real_host_restart_auto_reconnect_resumes_video`:
  - Configure a short `opts.handshake_timeout` (e.g., `Duration::from_millis(250)`) for the reconnect phase.
  - Start `connect_with_reconnect_using` **while the restarted host's UDP port `addr` is closed** (before calling `bind_host(&host_opts_2)`).
  - Observe `SessionState::Reconnecting { attempt, .. }` with `attempt >= 2` on `status_rx` (proving attempt 1 failed and exponential backoff retried across real host downtime), then bind and spawn `host_task2` on `addr`.
  - Assert reconnect succeeds, `session2.state() == SessionState::Active`, `frame2` resumes cleanly, and teardown completes with zero hung tasks.

---

## §5 Documentation & Crate Docstrings (`TASK-0174`)

Applies to `README.md`, `crates/perigee-host/src/lib.rs`, `crates/perigee-client/src/lib.rs`, `crates/perigee-host/src/backends/{wayland_shm.rs,uinput.rs,worker.rs}`, and `crates/perigee-client/src/render.rs`:
- Remove all references to deleted `perigee-ui`, `vendor/libcosmic`, `libcosmic`, `cosmic-config`, `ST_Rust_Age`, and `simply-transfer-link` from `README.md` (mentioning COSMIC strictly as a Wayland test ground only, and planned Phase 18 `perigee-tui`).
- Update `README.md` status table to reflect Phase 16 reality: 9 workspace crates, Wayland DMA-BUF + SHM multi-output capture, GStreamer VA-API/SW AV1 as live default (stand-in raw fixture for offline tests only), multi-monitor `/dev/uinput`, interactive `wgpu` + `winit` viewer (`perigee connect --window`, `Ctrl+Alt+Shift+Q`), bidirectional `arboard` clipboard (`wayland-data-control`), `ProfileStore` + auto-reconnect, `perigee-link` SSH pairing, and Phase 17/18 Windows & TUI roadmap.
- Update `README.md` Linux build & runtime prerequisites to match `.github/workflows/ci.yml` and `packaging/linux/package-linux.sh` (`pkg-config`, `libwayland-dev`, `libdrm-dev`, `libgbm-dev`, `libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`, plus runtime GStreamer plugins `gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-good`, `gstreamer1.0-plugins-bad`, and `libxkbcommon0` for `winit`).
- Update `README.md` live usage examples (`perigee-host --media live` + `perigee connect ... --window`, instead of pairing live mode with raw-only `--dump-frame`) and systemd service docs to accurately document the split `perigee-host.service` (`CAP_NET_RAW`, `PERIGEE_BROKER_SOCKET=/run/perigee/capture-broker.sock`, `--media follow-seat --codec av1`) + `perigee-capture-broker.{service,socket}` (`CAP_SETUID`, `CAP_SETGID`, `CAP_KILL`).
- Refresh stale Phase 5 / stand-in module docstrings in the 6 listed crate source files to match current implementation.

---

## §6 Nebulous Traceability

| Nebulous ID | Phase / Status | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- | :--- |
| `BUG-0096` | `production` (`pending`) | `§1` | `STEP 16A` |
| `BUG-0097` | `production` (`pending`) | `§2.1` | `STEP 16B`, `[USER] 16G` |
| `BUG-0098` | `production` (`pending`) | `§2.1` | `STEP 16B`, `[USER] 16G` |
| `TASK-0067` | `production` (`open`) | `§2.1` | `STEP 16B`, `[USER] 16G` |
| `TASK-0173` | `production` (`open`) | `§2.2`, `§2.3` | `STEP 16B`, `STEP 16C` |
| `BUG-0071` | `production` (`open`) | `§3.1`, `§3.2` | `STEP 16D`, `[USER] 16G` |
| `TASK-0103` | `production` (`open`) | `§3.1`, `§3.2` | `STEP 16D`, `[USER] 16G` |
| `BUG-0070` | `production` (`open`) | `§4.2` | `STEP 16E`, `[USER] 16G` |
| `TASK-0201` | `backlog` (`pending` — operator approval to pull into `production` or close after Phase 16) | `§4.3` | `STEP 16E` |
| `TASK-0174` | `production` (`open`) | `§5` | `STEP 16F` |
| `FEAT-0005` | `production` (`open`) | `§1`, `§4.2`, `§4.3` | `STEP 16A`, `STEP 16E`, `[USER] 16G` |
| `FEAT-0006` | `production` (`open`) | — (live verification) | `[USER] 16G` |
