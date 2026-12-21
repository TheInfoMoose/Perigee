# Phase 16 review

Range: `05505160364cd3eadd1bf0c0dd8e085db3c3b386..8bb190c4305cace1f560cc03926341ca729ac780`

## Independent pass

### Traced scope
Read every diff hunk in full across all changed code and manifest files (`Cargo.toml`, `Cargo.lock`, `crates/perigee-host/Cargo.toml`, `crates/perigee-common/src/store.rs`, `crates/perigee-cli/src/lib.rs`, `crates/perigee-cli/src/main.rs`, `crates/perigee-cli/tests/loopback.rs`, `crates/perigee-client/src/lib.rs`, `crates/perigee-client/src/render.rs`, `crates/perigee-client/src/window.rs`, `crates/perigee-host/src/backends/broker.rs`, `crates/perigee-host/src/backends/evdev.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/backends/uinput.rs`, `crates/perigee-host/src/backends/wayland_dmabuf.rs`, `crates/perigee-host/src/backends/wayland_shm.rs`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/daemon.rs`, `crates/perigee-host/src/host.rs`, `crates/perigee-host/src/lib.rs`, plus deleted `crates/perigee-host/src/backends/linux_capture.rs` and `crates/perigee-host/src/backends/linux_input.rs`). Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all exit `0`.

### Findings

1. **`crates/perigee-client/src/window.rs:606-613` and `crates/perigee-client/src/window.rs:1122-1129` (`ViewerViewportState::drain_latest_frame` / `ViewerApp::drain_latest_frame`) — `regression` (window title) / `old bug` (pointer frame size)**
   - **Trigger:** A valid frame (e.g., `1920x1080` `Rgba8`) is already displayed in `gpu.frame_texture`, and a subsequent frame arrives on `frame_rx` with an unsupported pixel format (e.g., `PixelFormat::NV12`) or invalid/truncated payload and different dimensions (e.g., `640x360`).
   - **Effect:** `ViewerViewportState::drain_latest_frame` unconditionally updates `self.last_frame_size = Some((frame.width, frame.height))` and returns `title_changed = true`, and `ViewerApp::drain_latest_frame` immediately calls `gpu.window.set_title(...)` *before* `gpu.upload_frame(&frame)` validates the format and buffer layout. When `upload_frame` skips the unsupported format or returns an error, the displayed `gpu.frame_texture` remains `1920x1080`, while both the window title (`regression` from `0550516`, where `set_title` only ran inside `upload_frame` after validation) and `CursorMoved` coordinate mapping (`old bug` carried over from `0550516`) now reflect the unrendered `640x360` dimensions.

2. **`crates/perigee-host/src/host.rs:963-978` (`bind_host`) and `crates/perigee-host/src/host.rs:259-261` (`parse_host_args`) — `new defect`**
   - **Trigger:** A library caller constructs `HostOptions { media: MediaMode::Live, ..HostOptions::default() }` or `HostOptions { media: MediaMode::FollowSeat, ..HostOptions::default() }` (where `HostOptions::default().codec` remains `HostCodec::Raw`, even though `HostCodec::default()` is now `HostCodec::Av1`) and calls `bind_host(&opts)`; or calls `parse_host_args(&["--media", "follow-seat"], HostOptions::from_env_with(...)?)` directly with `PERIGEE_CODEC=raw` instead of going through `resolve_host_command`.
   - **Effect:** `bind_host` succeeds, binds the QUIC UDP socket, and logs that the host is listening, only to fail every incoming client session later inside `HostSessionEngine::with_media_and_codec` with `"RawVideoEncoder is retired from live/follow-seat sessions; use HostCodec::Av1"`. Separately, calling `parse_host_args` directly with an env-populated `base` silently overwrites `HostCodec::Raw` to `HostCodec::Av1` because `parse_host_args` hardcodes `env_codec_explicit = false`.

3. **`crates/perigee-host/src/backends/worker.rs:111-123` and `crates/perigee-host/src/backends/broker.rs:49-61` (`WorkerCommand::build_with_options` / `format_spawn_request`) — `new defect`**
   - **Trigger:** Direct library invocation of `WorkerCommand::build_with_options(..., HostCodec::Raw)`, `WorkerCapturer::with_codec(HostCodec::Raw)`, or `format_spawn_request(&BrokerSpawnRequest { codec: HostCodec::Raw, .. })`.
   - **Effect:** Emits `--codec raw` or `"SPAWN <out> <mode> raw\n"`, which `capture-worker` (`parse_capture_worker_args`) and `capture-broker` (`parse_spawn_request`) now unconditionally reject. Unreachable via CLI or `HostSessionEngine` (which rejects `(FollowSeat, Raw)` upfront), but leaves an asymmetric internal API where formatter/builder accept a retired codec that the receiver always rejects.

### What was not checked
- Cross-platform compilation and tests on Windows (`x86_64-pc-windows-msvc`) and macOS (`aarch64-apple-darwin`) for the added `windows` (`Win32_Graphics_Gdi`) and `objc2-*` (`NSObject`, `CFCGTypes`, `CGDirectDisplay`, `MTLPixelFormat`, `CALayer`, `CAMetalLayer`) Cargo feature flags.
- Live Wayland / GPU execution of `perigee-client` (`wgpu` + `winit` window creation, minimize/restore, DPI scale-factor transitions, `Lost`/`Outdated` surface recovery, `Ctrl+Alt+Shift+Q`, and live title updates during reconnect) and live `perigee-host` Wayland VA-API/SW AV1 capture-and-stream (host environment is headless Linux sandbox without a live Wayland compositor or Windows/macOS runners).
- Non-code documentation (`README.md`) and tracking metadata (`.tracker/`, `.rocket/`, `.phased/`, `STEPPED_IMPLEMENTATION_PLAN.md`), which are intentionally excluded from the blind pass.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step contract verification
- **STEP 16A (`BUG-0096`, `FEAT-0005`):** Met. `ProfileStore::set_favorite` and `ProfileStore::remove` in `crates/perigee-common/src/store.rs` normalize and compare trimmed profile IDs, preserve `NotFound` errors for missing/blank IDs, and add both required regression tests.
- **STEP 16B (`BUG-0097`, `BUG-0098`, `TASK-0067`, `TASK-0173`):** Met (within Linux local verification). Root `Cargo.toml` adds `Win32_Graphics_Gdi` and all required macOS `objc2-*` features (`NSObject`, `CFCGTypes`, `CGDirectDisplay`, `MTLPixelFormat`, `CALayer`, `CAMetalLayer`), prunes all 19 unused external `[workspace.dependencies]`, and preserves `tempfile`, `ratatui`, and `crossterm`. Windows/macOS compilation remains gated on `[USER] 16G` CI confirmation.
- **STEP 16C (`TASK-0173`):** Met. Deleted `linux_capture.rs`, `linux_input.rs`, `HostSessionEngine::build_frame_capturer`, and `NativeInputInjector::linux_controller`; relocated `FrameCapturer` + `DRM_FORMAT_*` + `map_drm_fourcc_to_pixel_format` to `backends/mod.rs` and pure-Rust evdev helpers to `backends/evdev.rs` with root re-exports; pruned `wayland-protocols-wlr`, `x11rb`, and `xkbcommon` from manifests and `Cargo.lock`; synced `.rocket/components/perigee_host.toml`.
- **STEP 16D (`BUG-0071`, `TASK-0103`):** Met. `HostCodec::default()` is `Av1`; `parse_host_args`, `resolve_host_command`, `resolve_cli_command`, `parse_capture_worker_args`, `HostSessionEngine`, `WorkerCommand`, `WorkerCapturer`, and `CaptureBroker::parse_spawn_request` all default live/follow-seat paths to `Av1` (30 FPS) and reject `raw`, while `MediaMode::StandIn` keeps its cross-platform `Raw` test fixture.
- **STEP 16E (`BUG-0070`, `TASK-0201`, `FEAT-0005`):** Met. Added `ViewerConnectionState`, `ViewerTelemetry`, `format_window_title_with_state`, `run_viewer_window_with_status`, minimized/zero-size guards, `ScaleFactorChanged`, live-size `Lost`/`Outdated` recovery, `Focused(false)` modifier reset, `ViewerViewportState` headless state tests, CLI status watch wiring, and multi-attempt (`attempt >= 2`) host-restart reconnect loopback test.
- **STEP 16F (`TASK-0174`):** Met. `README.md` and all 6 crate/module docstrings refreshed with zero code changes and zero stale `perigee-ui`/`libcosmic`/`ST_Rust_Age`/`simply-transfer-link` references.
- **Deferrals / Amendments:** None (0 deferrals, 0 amendments). Working tree is clean (`git status --short` empty; all commits 16A–16F already committed and pushed to `origin/main` at `8bb190c`).

### Independent finding origin assignment
1. **Finding 1 (`window.rs` title/frame-size update before `upload_frame` validation):** Origin = `coder` (for moving `set_title` ahead of `upload_frame` validation) / `pre-existing` (for eager `last_frame_size` mutation). Not withdrawn.
2. **Finding 2 (`bind_host` missing fail-fast `(Live | FollowSeat, Raw)` validation & direct `parse_host_args` with env base):** Origin = `plan` (contract kept `HostOptions::default().codec == HostCodec::Raw` and `parse_host_args` signature without specifying fail-fast validation in `bind_host`). Not withdrawn.
3. **Finding 3 (`WorkerCommand::build_with_options` / `format_spawn_request` still accept/emit `HostCodec::Raw`):** Origin = `plan` (contract only specified rejecting `raw` on the parser/engine sides). Not withdrawn.

### Nebulous lifecycle stage check
- `neb --root /srv/devshare/Perigee stage --json`: `active_phase = "production"` (`production`: 36/60 closed; `post_production`: 0/1; `backlog`: 0/9).
- Plan header: `**Nebulous stage:** production`; `### Future phases` sets the `production -> post_production` exit criterion after Phases 15–18 (Phase 17 Windows host/client and Phase 18 `perigee-tui` remain in `production`).
- **Result:** No stage transition due; stay in `production`.

### Rocket Bench hierarchy check
- `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with **zero `[ERROR]`** and **zero `[WARN] HierarchyDrift`** (only 3 expected unpushed-feature info warnings on `perigee_core`, `perigee_snapshots`, `perigee_tui`).

## Finding Triage Cards

### Card 1 — Window title & pointer frame size updated before `upload_frame` validates format/layout
- **Class:** `regression` (window title) / `old bug` (pointer frame size)
- **Origin:** `coder` / `pre-existing`
- **Location:** `perigee_client` — `crates/perigee-client/src/window.rs:606-613`, `crates/perigee-client/src/window.rs:1122-1129`
- **Impact:** Runtime mismatch if an unsupported pixel format (e.g., `NV12`) or corrupt/truncated frame with new dimensions arrives after a valid frame: `last_frame_size` and the window title update to the unrendered frame's dimensions while `gpu.frame_texture` keeps the previous texture, skewing both title and `CursorMoved` coordinate mapping. Not triggered by current Linux AV1/Raw `Bgra8`/`Rgba8` decode paths, but becomes relevant when Phase 17/19 introduces Windows MF / NV12 paths.
- **Fix sketch:** Return `Result<bool>` from `GpuState::upload_frame` (whether a texture upload occurred) and commit `state.last_frame_size` + `window.set_title` only on `Ok(true)`. Blast radius: 1 file (`crates/perigee-client/src/window.rs`).
- **Recommended disposition:** `[backlog]` (severity `low`, scope `perigee_client`) — does not affect current Linux pipelines; can be picked up cleanly alongside Phase 17/19 decoder work (or `[next-phase]` if zero-regression strictness is preferred before Phase 17).

### Card 2 — `bind_host` lacks fail-fast validation for `(Live | FollowSeat, Raw)`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/host.rs:963-978`, `crates/perigee-host/src/host.rs:259-261`
- **Impact:** Library-API-only footgun (unreachable from `perigee-host` or `perigee host` CLIs, which route through `resolve_host_command`). A Rust caller passing `HostOptions { media: MediaMode::Live, ..Default::default() }` to `bind_host` succeeds in binding the UDP socket because `HostOptions::default().codec` is `Raw`, then fails every incoming client session at provisioning time.
- **Fix sketch:** Reject `matches!(options.media, MediaMode::Live | MediaMode::FollowSeat) && options.codec == HostCodec::Raw` at the start of `bind_host` before opening keys/socket, and document `resolve_host_command` on `parse_host_args`. Blast radius: 1 file (`crates/perigee-host/src/host.rs`).
- **Recommended disposition:** `[backlog]` (severity `low`, scope `perigee_host`) — CLI/service paths are unaffected; minor library ergonomics hardening.

### Card 3 — `WorkerCommand::build_with_options` and `format_spawn_request` still format retired `HostCodec::Raw`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/backends/worker.rs:111-123`, `crates/perigee-host/src/backends/broker.rs:49-61`
- **Impact:** `synthetic/test-only` — unreachable from CLI, broker, or `HostSessionEngine`; both caller and receiver reject `raw` on live/follow-seat paths.
- **Fix sketch:** Reject or remove `HostCodec::Raw` in worker command builder / broker request formatter. Blast radius: 2 files (`worker.rs`, `broker.rs`).
- **Recommended disposition:** `[drop]` — unreachable at runtime, defended on both sides, and keeping `format_spawn_request` as a pure wire serializer lets tests generate rejected `raw` lines cleanly.

## Handoff

- **Verdict:** PASS (Steps `16A`–`16F` met; all workspace fmt/clippy/test `--locked` gates and `rktb audit --strict` pass; 0 deferrals, 0 amendments).
- **Active Nebulous stage:** `production` (no stage transition; Phases 17–18 remain before `post_production`).
- **Next-phase findings filed:** None.
- **Backlog findings filed (`pending`, `low`):**
  - `BUG-0102` (`backlog/perigee_client`): Defer `ViewerViewportState::last_frame_size` and window title updates until `GpuState::upload_frame` validates format/layout.
  - `BUG-0103` (`backlog/perigee_host`): Reject `(MediaMode::Live | MediaMode::FollowSeat, HostCodec::Raw)` upfront in `bind_host`.
- **Closed `Advances:` items:** `BUG-0096`, `TASK-0173`, `TASK-0174`, `TASK-0201`.
- **Deferred steps to re-split:** None.
- **Open operator gates / decisions before Phase 17:**
  - Confirm `[USER] 16G` GitHub Actions CI (`windows-latest`, `macos-latest`, `ubuntu-latest`) on `origin/main` (`8bb190c`) to close `BUG-0097`, `BUG-0098`, `TASK-0067`.
  - Confirm `[USER] 16G` live Wayland checks (AV1 `follow-seat`, `wgpu` viewport + `Ctrl+Alt+Shift+Q`, auto-reconnect) to close `BUG-0071`, `TASK-0103`, `BUG-0070`, `FEAT-0005` (`FEAT-0006` stays open for file-list clipboard & `TASK-0188`).
  - Phase 17 (`Working Windows Host & Client Path`, `FEAT-0010`) is flagged as a `Carbon` escalation candidate in `STEPPED_IMPLEMENTATION_PLAN.md` for DXGI Desktop Duplication / Media Foundation FFI.

