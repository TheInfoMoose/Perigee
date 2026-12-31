# Phase 20b review

Range: `2ac44e3ce1bb47283467a193ee2e2705326899fe..82f815978d556043db8b84d111179858cb6b32cf`

## Independent pass

### Findings

1. **`crates/perigee-client/src/window.rs:934-942`** — `new defect`
   - **Trigger:** A `ViewerScalingMode::Native` viewer reconnects (`ViewerConnectionState::Reconnecting { .. } -> ViewerConnectionState::Connected`) when `topology_rx` is `None` (supported by `ViewerSessionChannels { topology_rx: None, .. }`), or whenever `flush_pending_resize_at` runs after `poll_connection_state_at` without an intervening `poll_topology_at`.
   - **Effect:** `poll_connection_state_at` resets `self.streamed_monitor_id = None` and `self.last_sent_resize = None` and schedules `self.pending_resize_due = Some(now)`, but does not reset `self.active_monitor_id`. Because `active_monitor_id` remains at the pre-reconnect monitor ID (e.g., `2`), `flush_pending_resize_at` emits a `ViewerResizeCommand` targeting the stale monitor from the prior session instead of `0` (or the new session's primary/streamed monitor); on Windows DXGI hosts this stale `monitor_id` is now explicitly rejected when the reconnected host captures a different monitor.

2. **`crates/perigee-client/src/window.rs:1660-1665`** — `new defect`
   - **Trigger:** Under `ViewerScalingMode::Native`, on a single `ViewerApp::about_to_wait` tick where both an initial/post-reconnect topology snapshot (`[1 (primary), 2 (non-primary)]`) and a decoded video frame carrying `monitor_id: 2` are already queued in their channels.
   - **Effect:** `about_to_wait` invokes `self.state.flush_pending_resize_at(self.resize_tx.as_ref(), now)` **before** `self.drain_latest_frame()`. Even though a frame from monitor `2` is already waiting in `frame_rx`, `flush_pending_resize_at` dispatches `ViewerResizeCommand { monitor_id: 1, ... }` first using the topology primary fallback, and `drain_latest_frame()` only updates `streamed_monitor_id = Some(2)` / `active_monitor_id = 2` afterwards—causing a spurious resize targeting monitor `1` and delaying the monitor `2` resize until the next `FRAME_POLL_INTERVAL` tick.

3. **`crates/perigee-host/src/daemon.rs:958-993`** — `new defect`
   - **Trigger:** A `FrameCapturer` emits a frame whose non-zero `captured_frame.display_id` differs from the `active_id` previously passed to `layout_sink` on initial `enumerate_monitors` (or switches `display_id` across frames) while `enumerate_monitors()` returns an unchanged `Vec<MonitorInfo>` (`diff_monitor_layouts(&last_sent_monitors, &monitors)` is empty).
   - **Effect:** `last_captured_display_id` is updated at line 959, but `layout_sink` is only invoked inside `if !updates.is_empty()` at line 965. The host input injector therefore keeps the earlier `active_monitor_id` until an unrelated topology diff or resize occurs. (Currently mitigated on `WaylandCapturer` and `WindowsDxgiCapturer` because `monitors[output_index].monitor_id` matches `captured_frame.display_id` initially, but leaves `layout_sink` desynchronized if any capturer's `display_id` diverges from slice index `output_index` without changing `monitors`.)

4. **`crates/perigee-cli/src/main.rs:160-176,564-570` and `crates/perigee-tui/src/runner.rs:290-297,371-388`** — `old bug`
   - **Trigger:** Auto-reconnect in `perigee-cli --window` or `perigee-tui` when the reconnected host's monitor topology differs from the pre-reconnect session (e.g., old primary monitor ID `2`, new primary monitor ID `1`).
   - **Effect:** `spawn_window_topology_forwarder` skips writing to `window_topology_tx` when the new session's initial topology is empty (`Vec::new()`), and reconnect never clears `window_topology_tx` before emitting `ViewerConnectionState::Connected`. `ViewerViewportState::poll_topology_at` therefore reads the stale pre-reconnect topology on the reconnect tick and immediately flushes a `ResizeRequest` with the previous session's primary monitor ID before the new host's `DisplayLayout` arrives.

### What was traced
- Read all 11 changed code files in full diff (`perigee-client`: `decode.rs`, `decode_mf.rs`, `render.rs`, `session.rs`, `window.rs`; `perigee-host`: `backends/mod.rs`, `backends/windows.rs`, `daemon.rs`, `headless.rs`, `host.rs`, `lib.rs`) and traced all callers/siblings (`DecodedFrameSurface` construction sites, `apply_resize_request` implementations, `layout_sink` / `output_index` wiring, `perigee-cli` / `perigee-tui` topology forwarding).
- Audited `synthesize_vkms_edid_v14` byte-by-byte against VESA EDID 1.4 base block + DTD bit layout, checksum, bounds validation, and `provision_vkms_device_at` / `cleanup_vkms_device_dir` rollback/teardown paths.
- Audited `resolve_dxgi_resize_target_index`, `resolve_refreshed_dxgi_monitor_state`, and `WindowsDxgiCapturer::apply_live_resize_request` (`#[cfg(target_os = "windows")]`) by source inspection.
- Checked for sensitive data (IPs, hostnames, emails, tokens, internal paths) across all changed code: none found (`example.com` used in tests).
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all pass on Linux `x86_64`.

### What was not checked
- Windows-target compilation (`#[cfg(target_os = "windows")]` blocks in `crates/perigee-client/src/decode_mf.rs` and `crates/perigee-host/src/backends/windows.rs`) was not compiled locally (Linux host toolchain only).
- Live Linux `vkms` configfs kernel interaction (with and without `connectors/connector0/edid` exposed) and live Windows DXGI multi-monitor `ChangeDisplaySettingsExW` execution were not run in this review session.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
- **`STEP 20BA` (`TASK-0263`, `01f8898`, Advances `BUG-0134`, `FEAT-0008`):** Met. All 5 `ALLOWED_FILES` in `crates/perigee-client/src/` match `.phased/interfaces/phase-20b.md` §1.1 & §2.1: `DecodedFrameSurface.monitor_id: u32` added and populated across `render.rs`, `decode.rs` (`extract_rgba_surface` + `RawBgra`), `decode_mf.rs` (`pull_output_once`), `session.rs`, and `window.rs`; `select_active_monitor_id`, `streamed_monitor_id`, `record_streamed_monitor_at`, `drain_latest_frame_at`, `ViewerApp::resumed` pending-frame recording, `poll_topology_at`, and `poll_connection_state_at` reconnect reset implemented; both required tests present and passing.
- **`STEP 20BB` (`TASK-0264`, `5adce8c`, Advances `BUG-0134`, `BUG-0136`, `TASK-0262`, `FEAT-0008`):** Met. `crates/perigee-host/src/daemon.rs` matches §2.2: `output_index` stored on `HostSessionEngine`, `resolve_captured_monitor_id` matches the 4-level precedence, `last_captured_display_id` tracks `captured_frame.display_id > 0`, `layout_sink` updates on initial monitors, `ResizeOutcome::Applied` (never using `req.monitor_id`), and `post_capture_monitors` diffs (`!updates.is_empty()`). `test_resize_request_rejects_invalid_and_clamps_standin_bounds` hardened to assert post-resize `(960, 540)` decimated frame dimensions, payload size, and `< MAX_WIRE_FRAME_BYTES`; `test_layout_sink_tracks_captured_monitor_across_resize_and_external_os_changes` present and passing.
- **`STEP 20BC` (`TASK-0265`, `c4ded00`, Advances `BUG-0134`, `BUG-0137`, `FEAT-0008`):** Met. `crates/perigee-host/src/backends/{windows.rs,mod.rs}` and `lib.rs` match §1.2 & §2.3: unconditionally compiled `ResolvedDxgiMonitorState`, `resolve_dxgi_resize_target_index`, and `resolve_refreshed_dxgi_monitor_state` implemented and re-exported; `#[cfg(target_os = "windows")] apply_live_resize_request` drops unused `scale_factor`, rejects uncaptured `monitor_id` before any DXGI/GDI call, and preserves authoritative enumerated `scale_factor`; required test present and passing. (Windows target compilation remains for `[USER] 20BE` CI.)
- **`STEP 20BD` (`TASK-0266`, `c57b017`, Advances `BUG-0135`, `FEAT-0008`):** Met. `crates/perigee-host/src/{headless.rs,host.rs,lib.rs}` match §1.3, §2.4, & §3: `VKMS_EDID_BLOCK_LEN`, `VirtualDisplayModeStatus`, `VirtualDisplayHandle::mode_status`, `synthesize_vkms_edid_v14`, and `format_virtual_display_created` implemented and re-exported; `provision_vkms_device_at_with_hook` runs `before_enable` before checking `connector0/edid`, writes EDID + `edid_enabled` only when `connector0/edid` exists and synthesis succeeds, never creates bogus configfs files, and cleans up `edid`/`edid_enabled` in `cleanup_vkms_device_dir`; `host.rs` prints `format_virtual_display_created(&handle)` and updates `HOST_USAGE`; both required tests present and passing.
- **Unrequested changes / deferrals / amendments:** None. Zero `Cargo.toml`/`Cargo.lock` drift; zero Phase 20b deferrals or amendments; working tree is clean (all Phase 20b commits already landed).
- **Nebulous lifecycle stage check:** `neb stage --json` reports `active_phase = "production"`, matching `STEPPED_IMPLEMENTATION_PLAN.md` (`**Nebulous stage:** production`) and `.phased/interfaces/phase-20b.md` §4.4. Latest git tag is `v0.0.3-rc1` (legacy). `production -> post_production` and `TASK-0233` (`v0.1.0-rc1`) remain held until `[USER] 20BE` cross-platform CI and live hardware verification complete. No stage transition proposed.
- **Rocket Bench hierarchy check:** `.rocket/` was unchanged in Phase 20b. `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift` (3 pre-existing unpushed-local-features `[WARN]` on `perigee_core`, `perigee_snapshots`, `perigee_tui`).

### Independent finding origins
1. `crates/perigee-client/src/window.rs:934-942` (`active_monitor_id` not reset on reconnect when `topology_rx` is `None`) — **Origin:** `plan` (§2.1 specified resetting `streamed_monitor_id` and `last_sent_resize`, omitting `active_monitor_id`).
2. `crates/perigee-client/src/window.rs:1660-1665` (`about_to_wait` calls `flush_pending_resize_at` before `drain_latest_frame`) — **Origin:** `plan` (pre-existing call order in `about_to_wait` was not updated in §2.1 when `record_streamed_monitor_at` was added to `drain_latest_frame`).
3. `crates/perigee-host/src/daemon.rs:958-993` (`layout_sink` not refreshed when `captured_frame.display_id` changes without a `diff_monitor_layouts` change) — **Origin:** `plan` (§2.2 gated post-capture `layout_sink` invocation strictly on `!diff_monitor_layouts(&last_sent_monitors, &monitors).is_empty()`).
4. `crates/perigee-cli/src/main.rs:160-176,564-570` and `crates/perigee-tui/src/runner.rs:290-297,371-388` (reconnect leaves stale topology in `window_topology_tx` until new `DisplayLayout` arrives) — **Origin:** `pre-existing` (introduced in Phase 20; outside Phase 20b `ALLOWED_FILES`).

## Finding Triage Cards

### Card 1 — Stale `active_monitor_id` after reconnect when `topology_rx` is `None`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_client` — `crates/perigee-client/src/window.rs:934-942`
- **Impact:** Low runtime impact — only affects `ViewerScalingMode::Native` sessions wired with `topology_rx: None` + `status_rx: Some(...)` (both `perigee-cli` and `perigee-tui` always wire `topology_rx: Some(...)`); emits a post-reconnect `ResizeRequest` with the previous session's `active_monitor_id` until a new frame arrives.
- **Fix sketch:** Reset `self.active_monitor_id = 0;` alongside `self.streamed_monitor_id = None;` inside `if reconnected` in `poll_connection_state_at`, plus a unit test with `topology_rx: None`. Blast radius: 1 file (`crates/perigee-client/src/window.rs`).
- **Recommended disposition:** `[backlog]` (`perigee_client`, `low`) — non-regression; does not affect `perigee-cli`/`perigee-tui` live paths or block `[USER] 20BE`.

### Card 2 — `ViewerApp::about_to_wait` flushes pending resize before draining queued video frames
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_client` — `crates/perigee-client/src/window.rs:1660-1665`
- **Impact:** Low runtime impact — in multi-monitor `ViewerScalingMode::Native` sessions where a non-primary frame (`monitor_id: 2`) arrives on the same event-loop tick as initial/reconnect topology, sends one transient `ResizeRequest` targeting primary monitor `1` (now safely rejected by Windows DXGI and unsupported on Wayland) and delays the `monitor_id: 2` resize by one tick (~4 ms).
- **Fix sketch:** Call `self.drain_latest_frame()` (using `now`) before `self.state.flush_pending_resize_at(self.resize_tx.as_ref(), now)` in `ViewerApp::about_to_wait` (after checking `self.disconnected`). Blast radius: 1 file (`crates/perigee-client/src/window.rs`).
- **Recommended disposition:** `[backlog]` (`perigee_client`, `low`) — self-corrects within 1 tick (~4 ms) and Windows DXGI now rejects uncaptured-monitor resizes safely; does not block `[USER] 20BE`.

### Card 3 — `HostSessionEngine` does not refresh `layout_sink` if `captured_frame.display_id` changes without a monitor layout diff
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/daemon.rs:958-993`
- **Impact:** `synthetic/test-only` under all current capturers (`WaylandCapturer`, `WindowsDxgiCapturer`, `WorkerCapturer`, `StandInCapturer` all match `monitors[output_index].monitor_id == captured_frame.display_id` initially and never switch `display_id` mid-session without changing `monitors`).
- **Fix sketch:** Track `last_layout_sink_active_id: Option<u32>` in `run_capture_loop_with_video` and call `layout_sink` if `resolve_captured_monitor_id(...)` changes even when `diff_monitor_layouts` is empty. Blast radius: 1 file (`crates/perigee-host/src/daemon.rs`).
- **Recommended disposition:** `[drop]` — zero runtime impact on any current capture backend; easy to revisit only if runtime monitor switching without topology change is ever added.

### Card 4 — Reconnect retains stale `window_topology_tx` snapshot in `perigee-cli` and `perigee-tui`
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_cli` / `perigee_tui` — `crates/perigee-cli/src/main.rs:160-176,564-570` and `crates/perigee-tui/src/runner.rs:290-297,371-388`
- **Impact:** Low runtime impact — on auto-reconnect to a host whose primary monitor ID changed across restarts, `window_topology_tx` retains the previous session's topology until the new host sends `DisplayLayout`, causing one transient `ResizeRequest` targeting the old session's primary monitor before self-correcting on the new `DisplayLayout` or frame 1.
- **Fix sketch:** Send `Vec::new()` to `window_topology_tx` on reconnect (or inside `spawn_window_topology_forwarder` when `initial.is_empty()`) before signaling `ViewerConnectionState::Connected`. Blast radius: 2 files (`crates/perigee-cli/src/main.rs`, `crates/perigee-tui/src/runner.rs`).
- **Recommended disposition:** `[backlog]` (`perigee_cli`, `low`) — pre-existing transient from Phase 20; self-corrects on first post-reconnect topology/frame and does not block `[USER] 20BE`.

## Handoff

- **Verdict:** PASS (`2ac44e3..82f8159`; `STEP 20BA`–`STEP 20BD` met `.phased/interfaces/phase-20b.md`, 0 regressions, 0 contract gaps, 0 `Cargo.toml`/`Cargo.lock` drift).
- **Nebulous stage:** `production` (no transition executed; `production -> post_production` and `TASK-0233` `v0.1.0-rc1` remain held until `[USER] 20BE`).
- **Closed items:** `TASK-0262`, `BUG-0136` (verified locally on commit `5adce8c`).
- **Still open for `[USER] 20BE`:** `BUG-0134`, `BUG-0135`, `BUG-0137`, `FEAT-0008` (Windows `#[cfg(target_os = "windows")]` CI compile + live Linux `vkms`/native scaling & Windows DXGI checks), plus carried-over `[USER] 19BD` items (`BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010`).
- **Filed `next-phase` items:** None.
- **Filed `backlog` items (`low`, pending):**
  - `BUG-0140` (`perigee_client`): Reset `ViewerViewportState::active_monitor_id` to `0` on reconnect when `topology_rx` is `None`.
  - `BUG-0141` (`perigee_client`): Drain queued video frames before flushing pending native resize in `ViewerApp::about_to_wait`.
  - `BUG-0142` (`perigee_cli`): Clear `window_topology_tx` on reconnect in `perigee-cli` and `perigee-tui` before signaling `Connected`.
- **Deferred steps to re-split:** None.
- **Operator action:** Run `[USER] 20BE` per `USER_STEPS.md`, then open a fresh `Neon High` `/phase-plan` session for post-`[USER] 20BE` closures / `TASK-0233` (`v0.1.0-rc1`) and `production -> post_production` transition.
