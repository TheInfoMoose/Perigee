# Phase 20b Authoritative Interface Reference

**Phase goal:** Close all 5 Phase 20 review follow-ups for `FEAT-0008` (`BUG-0134`, `BUG-0135`, `BUG-0136`, `BUG-0137`, `TASK-0262`) across `perigee-client` and `perigee-host` with zero `Cargo.toml`/`Cargo.lock` drift, zero COSMIC libraries, and `[USER] 20BE` carrying forward cross-platform CI and live Linux/Windows hardware verification (`USER_STEPS.md`).
**Scope:** `perigee_client` (`crates/perigee-client`), `perigee_host` (`crates/perigee-host`).

---

## §1 Shared Types & Data Structures

### §1.1 `perigee-client` Frame Surface Monitor Identity (`crates/perigee-client/src/render.rs`)

- `DecodedFrameSurface` adds one public field:
  ```rust
  /// Remote monitor ID reported on the source [`perigee_protocol::VideoFrameMessage`] (`0` when unspecified).
  pub monitor_id: u32,
  ```
- All internal construction sites (`render.rs`, `decode.rs`, `decode_mf.rs`, `session.rs`, `window.rs`) populate `monitor_id`; live decoders (`extract_rgba_surface`, `ClientVideoDecoder::decode` `VideoCodec::RawBgra`, and Windows `MediaFoundationVideoDecoder` `pull_output_once`) copy `frame.monitor_id` verbatim.

### §1.2 `perigee-host` Windows DXGI Refreshed Monitor Snapshot (`crates/perigee-host/src/backends/windows.rs`, re-exported at `backends/mod.rs` and `lib.rs`)

Unconditionally compiled (cross-platform) value type used by `WindowsDxgiCapturer::apply_live_resize_request` and cross-platform unit tests:
```rust
/// Authoritative post-resize geometry and scale factor resolved from enumerated Windows outputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedDxgiMonitorState {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: u32,
    pub scale_factor: f32,
}
```

### §1.3 `perigee-host` Linux `vkms` Mode Status & EDID Constants (`crates/perigee-host/src/headless.rs`, re-exported at `lib.rs`)

```rust
/// Length of a standard VESA EDID 1.4 base block in bytes.
pub const VKMS_EDID_BLOCK_LEN: usize = 128;

/// Whether a provisioned Linux `vkms` virtual display applied the requested mode via configfs EDID
/// or fell back to kernel default modes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayModeStatus {
    /// A synthesized 128-byte EDID v1.4 block was written to `connectors/connector0/edid`
    /// (and `edid_enabled` set to `"1\n"` when present).
    AppliedViaConfigfsEdid,
    /// Requested geometry was validated, but custom mode programming was not applied by
    /// `vkms` configfs (either the running kernel does not expose `connectors/connector0/edid`
    /// or the mode exceeds 128-byte EDID v1.4 DTD limits), so kernel default modes remain active.
    KernelDefaultModes { reason: String },
}
```
- `VirtualDisplayHandle` adds one public field:
  ```rust
  /// Whether the requested resolution/refresh rate was programmed via configfs EDID or fell back
  /// to kernel default modes.
  pub mode_status: VirtualDisplayModeStatus,
  ```

---

## §2 Public Signatures & Error Contracts

### §2.1 `perigee-client` Streamed Monitor Tracking (`crates/perigee-client/src/window.rs`)

- Private helper signature update:
  ```rust
  fn select_active_monitor_id(monitors: &[MonitorInfo], streamed_monitor_id: Option<u32>) -> u32
  ```
  - If `streamed_monitor_id` is `Some(id)` with `id > 0`: returns `id` (never overridden by `m.is_primary`).
  - Otherwise: returns primary monitor's `monitor_id` (`m.is_primary`), else `monitors.first().map_or(0, |m| m.monitor_id)`.
- `ViewerViewportState` adds `streamed_monitor_id: Option<u32>` (initialized to `None`) and:
  - `fn record_streamed_monitor_at(&mut self, monitor_id: u32, now: Instant) -> bool`
    - When `monitor_id == 0`: leaves `streamed_monitor_id` and `active_monitor_id` unchanged and returns `false`.
    - When `monitor_id > 0`: sets `self.streamed_monitor_id = Some(monitor_id)`. If `self.active_monitor_id != monitor_id`, updates `self.active_monitor_id = monitor_id`; if `self.scaling_mode == ViewerScalingMode::Native && self.can_render()`, sets `self.pending_resize_due = Some(now)` so a resize re-sync emits immediately for the streamed monitor (missing dedup against any earlier `last_sent_resize` targeting a different `monitor_id`); returns `true`.
  - `fn drain_latest_frame_at(&mut self, frame_rx: &mut tokio::sync::mpsc::Receiver<DecodedFrameSurface>, now: Instant) -> FrameDrainOutcome`
    - Calls `self.record_streamed_monitor_at(frame.monitor_id, now)` when `latest` is `Some(ref frame)`.
    - Existing `drain_latest_frame(&mut self, frame_rx)` delegates to `self.drain_latest_frame_at(frame_rx, Instant::now())`.
  - `ViewerApp::resumed`: when consuming `self.pending_frame`, also invokes `self.state.record_streamed_monitor_at(frame.monitor_id, now)` so pre-GPU frames received before `GpuState::new` cannot lose monitor selection or initial re-sync.
  - `ViewerViewportState::poll_topology_at`: passes `self.streamed_monitor_id` to `select_active_monitor_id(&monitors, self.streamed_monitor_id)`.
  - `ViewerViewportState::poll_connection_state_at`: on `ViewerConnectionState::Reconnecting { .. } -> ViewerConnectionState::Connected`, resets `self.streamed_monitor_id = None` alongside `self.last_sent_resize = None` before scheduling immediate re-sync so a host restarted on a different `--output` starts fresh.

### §2.2 `perigee-host` Captured Monitor & `layout_sink` Sync (`crates/perigee-host/src/daemon.rs`)

- `HostSessionEngine` stores `output_index: usize` (populated from `options.output_index` in `with_session_options`).
- Private pure helper:
  ```rust
  fn resolve_captured_monitor_id(
      monitors: &[MonitorInfo],
      captured_display_id: Option<u32>,
      output_index: usize,
  ) -> u32
  ```
  - Precedence:
    1. `captured_display_id` if `Some(id)` with `id > 0` and `monitors.iter().any(|m| m.monitor_id == id)`.
    2. `monitors.get(output_index).map(|m| m.monitor_id)`.
    3. `captured_display_id` if `Some(id)` with `id > 0`.
    4. Primary monitor (`m.is_primary`), else `monitors.first()`, else `(output_index as u32).saturating_add(1)`.
- `HostSessionEngine::run_capture_loop_with_video`:
  - Tracks `last_captured_display_id: Option<u32>` (initialized `None`, updated to `Some(captured_frame.display_id)` whenever `captured_frame.display_id > 0`).
  - On initial non-empty `initial_monitors`: if `layout_sink` is `Some(sink)`, calls `sink(monitors.clone(), resolve_captured_monitor_id(&monitors, last_captured_display_id, output_index))`.
  - On `ResizeOutcome::Applied(monitors)`: if `layout_sink` is `Some(sink)` and `!monitors.is_empty()`, calls `sink(monitors.clone(), resolve_captured_monitor_id(&monitors, last_captured_display_id, output_index))` (NEVER `req.monitor_id`).
  - On `post_capture_monitors` layout change (`!diff_monitor_layouts(&last_sent_monitors, &monitors).is_empty()`): if `layout_sink` is `Some(sink)`, calls `sink(monitors.clone(), resolve_captured_monitor_id(&monitors, last_captured_display_id, output_index))` before updating `last_sent_monitors`.

### §2.3 `perigee-host` Windows DXGI Resize Target Guard & Scale Factor Preservation (`crates/perigee-host/src/backends/windows.rs`, re-exported at `backends/mod.rs` and `lib.rs`)

- Unconditionally compiled (cross-platform) helpers:
  ```rust
  pub fn resolve_dxgi_resize_target_index(
      requested_monitor_id: u32,
      captured_display_id: u32,
      target_output_index: usize,
  ) -> std::result::Result<usize, String>
  ```
  - Returns `Ok(target_output_index)` when `requested_monitor_id == 0 || requested_monitor_id == captured_display_id`.
  - Returns `Err(...)` naming both `requested_monitor_id` and `captured_display_id` when a resize request targets a non-captured monitor.
  ```rust
  pub fn resolve_refreshed_dxgi_monitor_state(
      refreshed_monitors: &[MonitorInfo],
      display_id: u32,
      target_output_index: usize,
      fallback: ResolvedDxgiMonitorState,
  ) -> ResolvedDxgiMonitorState
  ```
  - Selects the monitor matching `m.monitor_id == display_id`, else `refreshed_monitors.get(target_output_index)`, returning its `x`, `y`, `width`, `height`, `refresh_rate_hz`, and authoritative `scale_factor` (falling back to `fallback` when absent).
- `#[cfg(target_os = "windows")] WindowsDxgiCapturer::apply_live_resize_request(&mut self, monitor_id: u32, width: u32, height: u32) -> Result<ResizeOutcome>`:
  - Calls `resolve_dxgi_resize_target_index(monitor_id, self.display_id, self.target_output_index)` before touching any DXGI/GDI API; on `Err(reason)` returns `Ok(ResizeOutcome::Unsupported(reason))` without mutating any monitor or `self.scale_factor`.
  - After `ChangeDisplaySettingsExW` succeeds and `self.live_session = None`, enumerates `refreshed_monitors = enumerate_windows_outputs()?` without overwriting any monitor's `scale_factor`.
  - Resolves `next_state = resolve_refreshed_dxgi_monitor_state(&refreshed_monitors, self.display_id, self.target_output_index, fallback)` and updates `self.origin_x`, `self.origin_y`, `self.surface`, `self.refresh_rate_hz`, `self.scale_factor = next_state.scale_factor`, and `self.monitors = refreshed_monitors`, returning `Ok(ResizeOutcome::Applied(self.monitors.clone()))`.

### §2.4 `perigee-host` Linux `vkms` ConfigFS EDID Synthesis & Honest Reporting (`crates/perigee-host/src/headless.rs`, `host.rs`, `lib.rs`)

- Public helpers in `headless.rs` (re-exported at `lib.rs`):
  ```rust
  pub fn synthesize_vkms_edid_v14(
      width: u32,
      height: u32,
      refresh_rate_hz: u32,
  ) -> anyhow::Result<[u8; VKMS_EDID_BLOCK_LEN]>
  ```
  - Validates `320..=4095` width, `240..=4095` height, `30..=240` Hz, and reduced-blanking (`hblank = 160`, `vblank = 36`) pixel clock `(width + 160) * (height + 36) * refresh_rate_hz / 10_000` in `1..=65535` (<= `655.35 MHz`); returns descriptive `Err` when exceeded (e.g., `7680x4320@60Hz`, `3840x2160@120Hz`).
  - Produces a valid 128-byte VESA EDID 1.4 base block (`00 FF FF FF FF FF FF 00` header, version `1.4`, digital input, valid 18-byte DTD at bytes `54..72` encoding `width`/`height`/blanking/sync/pixel-clock, `"Perigee VKMS"` monitor name descriptor, `0` extensions, byte `127` checksum making the 128-byte modulo-256 sum equal `0`).
  ```rust
  pub fn format_virtual_display_created(handle: &VirtualDisplayHandle) -> String
  ```
  - `AppliedViaConfigfsEdid` -> `virtual-display created: <device_name> at <device_dir> (applied via configfs EDID: <width>x<height>@<refresh_rate_hz>Hz)`
  - `KernelDefaultModes { reason }` -> `virtual-display created: <device_name> at <device_dir> (requested <width>x<height>@<refresh_rate_hz>Hz not applied: <reason>)`
- `provision_vkms_device_at_with_hook` / `provision_vkms_device_at`:
  - Runs `before_enable(&device_dir)?;` before inspecting `connectors/connector0/edid`.
  - If `connector0.join("edid").exists()`:
    - On `Ok(edid)` from `synthesize_vkms_edid_v14`: writes `&edid` to `connector0/edid`, writes `"1\n"` to `connector0/edid_enabled` if `connector0.join("edid_enabled").exists()`, and sets `mode_status = VirtualDisplayModeStatus::AppliedViaConfigfsEdid`.
    - On `Err(err)`: does not write `connector0/edid`, does not fail provisioning, and sets `mode_status = VirtualDisplayModeStatus::KernelDefaultModes { reason }` naming the requested geometry and EDID DTD limit.
  - If `connector0.join("edid").exists()` is `false`:
    - Does NOT create `connector0/edid` (avoiding `EPERM`/`EACCES` on mainline Linux 6.12–7.2 `vkms` configfs) and sets `mode_status = VirtualDisplayModeStatus::KernelDefaultModes { reason }` explaining that the kernel `vkms` configfs ABI does not expose `connectors/connector0/edid` and uses kernel default `drm_add_modes_noedid` modes.
- `cleanup_vkms_device_dir`: calls `remove_file_best_effort` on `connector0/edid` and `connector0/edid_enabled` before `remove_item_group_if_exists(&connector0)`.

---

## §3 Schemas, CLI Flags & User-Visible Strings

- `perigee-host virtual-display create [--name <name>] [--width <w>] [--height <h>] [--refresh <hz>]` (`crates/perigee-host/src/host.rs`):
  - Preserves all CLI flags and defaults (`perigee0`, `1920`, `1080`, `60`).
  - Prints `crate::headless::format_virtual_display_created(&handle)` (truthfully reporting configfs EDID application vs kernel default modes).
  - Updates `HOST_USAGE` to note that `--width`/`--height`/`--refresh` are applied via configfs EDID when exposed by the kernel and otherwise fall back to kernel default `vkms` modes.

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero Dependency / Lockfile Drift:** No step modifies any `Cargo.toml` or `Cargo.lock`. Every `cargo` command passes `--locked`.
2. **`.rocket/` Component Boundaries:** `perigee_client` (`STEP 20BA`) and `perigee_host` (`STEPS 20BB–20BD`) remain strictly decoupled (no new inter-crate deps; zero `.rocket/` edits needed).
3. **Physical Hardware & Cross-Platform Safety:**
   - Unit tests never mutate `/sys/kernel/config/vkms` or call live Win32 `ChangeDisplaySettingsExW`.
   - `decode_mf.rs` (`#[cfg(target_os = "windows")]`) and `windows.rs` (`#[cfg(target_os = "windows")]`) remain zero-warning under `windows-latest` Clippy (`-D warnings`) without unused parameters or imports.
4. **Nebulous Lifecycle Stage:** Remains in `production` (`TASK-0233` `v0.1.0-rc1` cut and `production -> post_production` remain held until `[USER] 20BE` cross-platform CI + live hardware verification completes).

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `BUG-0134` | `§1.1`, `§2.1` (client) | `STEP 20BA` |
| `BUG-0134` | `§2.2` (host `layout_sink`) | `STEP 20BB` |
| `BUG-0134` | `§1.2`, `§2.3` (Windows DXGI target guard) | `STEP 20BC` |
| `BUG-0136` | `§2.2` (external OS layout change `layout_sink`) | `STEP 20BB` |
| `TASK-0262` | `§2.2` (hardened stand-in clamp wire test) | `STEP 20BB` |
| `BUG-0137` | `§1.2`, `§2.3` (Windows `scale_factor` preservation) | `STEP 20BC` |
| `BUG-0135` | `§1.3`, `§2.4`, `§3` (`vkms` configfs EDID + honest status) | `STEP 20BD` |
| `FEAT-0008`, `BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `BUG-0134`–`BUG-0137`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010` | `§4` (CI + live Linux `vkms` / Windows WTS & native scaling verification) | `[USER] 20BE` (`USER_STEPS.md`) |
