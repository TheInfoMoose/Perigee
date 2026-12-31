# Phase 20 review

Range: `728097c00d98f3e814a9ebf880fb0baea050ffb5..9a3f1ffc8288e807a98343ee7ef7ca5e0d796f16`

## Independent pass

### Findings

1. **`new defect` — Multi-monitor non-primary capture gets wrong resize target and misdirected input layout**
   - **Location:** `crates/perigee-host/src/daemon.rs:819-834`, `crates/perigee-client/src/window.rs:554-560`, `crates/perigee-host/src/backends/windows.rs:1353-1397`
   - **Trigger:** Host streams a non-primary monitor on a multi-monitor setup (e.g. `--output 1`, `display_id = 2` while `monitor_id = 1` is primary) and a client connects with `--scaling native`.
   - **Effect:** `select_active_monitor_id` (`window.rs:554-560`) unconditionally selects the primary monitor (`m.is_primary`, `monitor_id = 1`) instead of the monitor being streamed (`frame.monitor_id`), so the client sends `ResizeRequest { monitor_id: 1, ... }`. On `WindowsDxgiCapturer`, `apply_live_resize_request` resizes monitor 1 instead of the captured monitor 2 and unconditionally sets `self.scale_factor = scale_factor` (`windows.rs:1396`) even though `target_monitor_id != self.display_id`. Worse, `daemon.rs:822-833` then invokes `layout_sink(monitors, active_id)` with `active_id = req.monitor_id` (`1`), overwriting the host input injector's `active_monitor_id` from `2` to `1` and routing all subsequent pointer events to the wrong monitor while video continues capturing monitor 2.

2. **`new defect` — `vkms` virtual-display `width`, `height`, and `refresh_rate_hz` are silently ignored during configfs provisioning**
   - **Location:** `crates/perigee-host/src/headless.rs:233-350`, `crates/perigee-host/src/host.rs:946-965`
   - **Trigger:** Invoking `perigee-host virtual-display create --width 2560 --height 1440 --refresh 120` (or calling `provision_vkms_device` / `provision_vkms_device_at` with any `VirtualDisplayConfig`).
   - **Effect:** `config.width`, `config.height`, and `config.refresh_rate_hz` are validated and echoed back in `VirtualDisplayHandle` and CLI output (`virtual-display created: ... (2560x1440@120Hz)`), but none of those fields are ever written to `vkms` configfs or applied as an EDID/mode to the connector. The kernel virtual display is created with default `vkms` modes regardless of the requested geometry/refresh rate.

3. **`new defect` — External OS monitor layout changes do not refresh host input injector `layout_sink`**
   - **Location:** `crates/perigee-host/src/daemon.rs:918-942`
   - **Trigger:** An external OS-side monitor hotplug or display geometry change occurs on `MediaMode::Live` (Linux Wayland or Windows DXGI) without an inbound client `ResizeRequest`.
   - **Effect:** `run_capture_loop_with_video` detects the change via `diff_monitor_layouts(&last_sent_monitors, &monitors)` and streams `DisplayRemoved`/`DisplayAdded`/`DisplayLayout` to the client, but never invokes `layout_sink`. Because `screen_sink` explicitly only updates `screen_width`/`screen_height` without mutating `output_layout` (`uinput.rs:372`, `windows.rs:2461`), the host input injector keeps stale multi-monitor offsets and virtual desktop bounds after external monitor changes.

4. **`new defect` — Windows live resize causes spurious `scale_factor` flip-flop in `DisplayLayout`**
   - **Location:** `crates/perigee-host/src/backends/windows.rs:1351-1399`, `crates/perigee-host/src/backends/windows.rs:1402-1427`
   - **Trigger:** Live `WindowsDxgiCapturer` applies a `ResizeRequest` whose `scale_factor` differs from the Windows OS DPI scale (e.g., `1.5` on a `1.0` display).
   - **Effect:** `apply_live_resize_request` overwrites `monitor.scale_factor = scale_factor` (although `ChangeDisplaySettingsExW` does not change Windows DPI) and sets `self.live_session = None`, returning `ResizeOutcome::Applied(monitors)` so the host emits `DisplayLayout` with `scale_factor = 1.5`. On the very next capture iteration, `capture_live_frame` calls `reinitialize_live_session`, which re-enumerates `enumerate_windows_outputs()` using the true OS scale factor (`1.0`), causing `daemon.rs:918-942` to immediately emit a second `DisplayLayout` reverting `scale_factor` back to `1.0`.

5. **`test defect` — Stand-in clamp test verifies wire frame size on a stale pre-resize `320x180` frame**
   - **Location:** `crates/perigee-host/src/daemon.rs:4065-4076`
   - **Trigger:** Running `test_resize_request_rejects_invalid_and_clamps_standin_bounds`.
   - **Effect:** After sending `ResizeRequest(1, 3840, 2160, 2.0)` and awaiting the clamped `1920x1080` `DisplayLayout`, the test pops a single message from `video_rx.recv()` without draining earlier `320x180` frames or asserting post-resize dimensions (`960x540` after `fit_raw_frame` decimation, or `1920x1080`). Because the capture loop is already streaming `320x180` frames into the 64-slot `video_rx` channel prior to the resize, the `encoded_bytes.len() < MAX_WIRE_FRAME_BYTES` check evaluates a stale pre-resize frame and could pass even if post-resize encoding failed or exceeded the wire limit.

6. **`new defect` — Async `resize_forwarder` silently drops resize requests when `wire_tx` is transiently full**
   - **Location:** `crates/perigee-cli/src/main.rs:389-401`, `crates/perigee-tui/src/runner.rs:158-170`, `crates/perigee-client/src/window.rs:756-761`
   - **Trigger:** `ViewerApp` emits a `ViewerResizeCommand` onto `window_resize_tx` while `bridge.pipeline.wire_tx` is transiently full under bursty input/clipboard traffic.
   - **Effect:** `ViewerViewportState::flush_pending_resize_at` (`window.rs:756-761`) records `self.last_sent_resize = Some(key)` as soon as `window_resize_tx.try_send` succeeds. Both async `resize_forwarder` tasks (`main.rs:393`, `runner.rs:162`) then call `try_send_resize_request` and discard the `bool` result instead of awaiting `send_resize_request(...).await`. A dropped resize is never retried until the user resizes the window again.

7. **`new defect` — TUI omits `Scaling` mode in compact wide details (`84x18..24`) and narrow details (`60..=83` cols)**
   - **Location:** `crates/perigee-tui/src/ui.rs:330-358`, `crates/perigee-tui/src/ui.rs:401-475`
   - **Trigger:** Selecting a profile in `perigee tui` when terminal width is `< 84` columns (`render_details_narrow`) or when wide Connection Details falls back to `compact_lines` (e.g., `84x18..24` or when a long profile name/pinned key wraps beyond `inner.height`).
   - **Effect:** `Scaling: Letterbox/Native` is only rendered in `render_details_wide`'s non-compact path (`ui.rs:280-283`), even though `compact_lines` only uses 6 of the 7 available inner rows at `84x18`. Users on narrow or short terminals cannot inspect a profile's scaling mode without opening the Edit modal.

### What was checked & not checked
- **Checked:** All 19 changed Rust source/test files in `crates/` (`perigee-common`, `perigee-protocol`, `perigee-host`, `perigee-client`, `perigee-cli`, `perigee-tui`) in full, including every `FrameCapturer::enumerate_monitors` implementation, encoder/decoder/renderer resize handling (`RawVideoEncoder`, `GstreamerVideoEncoder`, `MediaFoundationVideoEncoder`, `wgpu` texture rebuild), TUI layout math at `60x18` and `84x18..24`, and sensitive data scan (clean; reserved `192.0.2.x`, `127.0.0.1`, `example.com` only).
- **Not checked:** Runtime execution of `cargo test` / `cargo clippy` / cross-compilation (`x86_64-pc-windows-gnu`), live Linux kernel `vkms` configfs behavior on kernel >= 6.12, and live Windows `ChangeDisplaySettingsExW` / DXGI duplication re-acquisition on physical hardware.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step contract verification
- **STEP 20A (`perigee-common`, `perigee-protocol`):** Met. `ScalingMode`, `ScalingModeParseError`, `ConnectionProfile.scaling_mode` (`#[serde(default)]`, schema v1 preserved), active `TopologyMessage` docstrings (zero wire changes), and both unit tests implemented per `.phased/interfaces/phase-20.md` §1.1–§1.2.
- **STEP 20B (`perigee-host`: `headless.rs`, `backends/mod.rs`, `backends/windows.rs`):** Met structurally with all symbols, safety comments, non-live guards, rollback logic, and 5 unit tests per §1.3 & §2.1–§2.2. Surfacing Findings #2 and #4 (both originating from the interface spec/plan) and the `windows.rs:1396` sibling in Finding #1.
- **STEP 20C (`perigee-host`: `daemon.rs`, `host.rs`, `lib.rs`):** Met structurally with initial/diffed `TopologyMessage` streaming, non-blocking latest-wins `ResizeRequest`, `StandInCapturer` clamping, `perigee-host virtual-display create|remove`, re-exports, and tests per §1.3, §2.3, §3.1. Surfacing Findings #1, #3, and #5.
- **STEP 20D (`perigee-client`: `session.rs`, `connect.rs`):** Met. `apply_topology_message`, `topology_tx`, `subscribe_topology`, `monitors`, `send_resize_request`, `try_send_resize_request`, preserved 4-tuple signatures, and both tests implemented per §2.4.
- **STEP 20E (`perigee-client`: `window.rs`, `lib.rs`):** Met per §1.4 & §2.4 (including `RESIZE_REQUEST_DEBOUNCE`, `ViewerScalingMode`, `ViewerResizeCommand`, `ViewerSessionChannels`, `ScaleFactorChanged`, reconnect re-sync, preserved wrappers, and headless tests). Client-side primary-monitor selection (`window.rs:554-560`) contributes to Finding #1 when the host streams a non-primary output.
- **STEP 20F (`perigee-cli`: `lib.rs`, `main.rs`, `tests/loopback.rs`):** Met per §3.2 (`--scaling <letterbox|native>`, profile CRUD/precedence, `Edit` all-`None` guard, reconnect forwarders, and loopback resize integration test). Async `resize_forwarder` `try_send` drop behavior (Finding #6) followed §3.2 verbatim.
- **STEP 20G (`perigee-tui`: `forms.rs`, `ui.rs`, `runner.rs`):** Met per §3.3 (6th field after `AutoReconnect`, `app.rs` untouched, `60x18` modal error-budget word-wrap clamp, `84x18..24` safe wide details, reconnect forwarders, and both tests). Compact/narrow omission of `Scaling:` (Finding #7) followed §3.3's 6-row `compact_lines` constraint verbatim.
- **Unrequested changes / deferrals / amendments:** None. All 19 changed code files are strictly inside their step `ALLOWED_FILES`; zero `Cargo.toml`/`Cargo.lock` drift; 0 deferrals; 0 amendments.

### Nebulous lifecycle stage check
- `neb stage --json` reports `active_phase = "production"` (`pre_production`: 257/257 closed; `production`: 100/123 closed; `post_production`: 0/1; `backlog`: 0/25), matching the plan header `**Nebulous stage:** production`.
- Latest git tag is legacy `v0.0.3-rc1`; `TASK-0233` (`v0.1.0-rc1`) and the `production -> post_production` transition remain intentionally held until `[USER] 20H` cross-platform CI + live hardware verification completes (`.phased/interfaces/phase-20.md` §4.6). **No stage transition proposed.**

### Rocket Bench hierarchy check
- `.rocket/` was unchanged in Phase 20. All code changes align with `.rocket/project.toml` boundaries (`perigee_common`, `perigee_protocol`, `perigee_host`, `perigee_client`, `perigee_cli`, `perigee_tui`), with zero new crate dependencies.

### `Advances:` items assessment
- All Phase 20 code steps advance `FEAT-0008`. **`FEAT-0008` should remain `open`** because `[USER] 20H` (cross-platform CI/Clippy + live Linux `vkms` & native scaling checks) has not yet run and Findings #1–#2 impact `FEAT-0008` runtime correctness.
- Working tree has zero uncommitted phase deliverables.

### Independent finding origins & duplicate check
Read-only `neb list --json` confirmed zero existing duplicates for Findings #1–#7. No independent findings are withdrawn.

| # | Class | Origin | Duplicate in `neb` |
| :-: | :--- | :--- | :--- |
| 1 | `new defect` | `coder` (`daemon.rs`, `windows.rs`) / `plan` (`window.rs`) | None |
| 2 | `new defect` | `plan` | None |
| 3 | `new defect` | `coder` | None |
| 4 | `new defect` | `plan` | None |
| 5 | `test defect` | `coder` | None |
| 6 | `new defect` | `plan` | None |
| 7 | `new defect` | `plan` | None |

## Finding Triage Cards

### Card 1 — Multi-monitor non-primary capture gets wrong resize target and misdirected input layout
- **Class:** `new defect`
- **Origin:** `coder` (host `layout_sink` & `self.scale_factor`) / `plan` (client `is_primary` heuristic)
- **Location:** `perigee_host` + `perigee_client` — `crates/perigee-host/src/daemon.rs:819-834`, `crates/perigee-host/src/backends/windows.rs:1353-1397`, `crates/perigee-client/src/window.rs:554-560`
- **Impact:** Concrete runtime bug (high) — on multi-monitor Windows hosts streaming a non-primary output (`--output 1`), `--scaling native` resizes monitor 1 instead of monitor 2 and `daemon.rs:822-833` repoints `layout_sink` (`active_monitor_id`) to monitor 1, sending all mouse input to the wrong monitor.
- **Fix sketch:** Track the host capturer's active `display_id` (from `captured_frame.display_id` / `output_index + 1`) when calling `layout_sink` instead of `req.monitor_id`, only update `self.scale_factor` in `windows.rs` when `target_monitor_id == self.display_id`, and in `window.rs` prefer the streamed `frame.monitor_id` (falling back to primary/first/`0`) as `active_monitor_id`. Blast radius: 3 files (`daemon.rs`, `backends/windows.rs`, `window.rs`).
- **Recommended disposition:** `[next-phase]` — high-severity multi-monitor input/resize corruption in `FEAT-0008`.

### Card 2 — `vkms` virtual-display `width`, `height`, and `refresh_rate_hz` are silently ignored
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/headless.rs:233-350`, `crates/perigee-host/src/host.rs:946-965`
- **Impact:** Concrete runtime/UX defect (medium) — `perigee-host virtual-display create --width 2560 --height 1440 --refresh 120` validates and prints `(2560x1440@120Hz)` while writing zero resolution/refresh/EDID configuration to `vkms` configfs.
- **Fix sketch:** Either write a valid synthesized EDID blob to `connectors/connector0/edid` when exposed by the kernel (reporting clearly in CLI output when the running kernel lacks configfs EDID support so the user knows `vkms` default modes apply), or explicitly document/report requested vs kernel-applied mode rather than claiming the geometry was applied. Blast radius: 2 files (`headless.rs`, `host.rs`).
- **Recommended disposition:** `[next-phase]` — directly affects `[USER] 20H` live Linux `vkms` testing and `FEAT-0008` operator truthfulness.

### Card 3 — External OS monitor layout changes do not refresh host input injector `layout_sink`
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `perigee_host` — `crates/perigee-host/src/daemon.rs:918-942`
- **Impact:** Concrete runtime bug (medium) — external OS monitor hotplug/resize on `MediaMode::Live` updates client `DisplayLayout` but leaves `UinputInjector` / `WindowsSendInputInjector` with stale multi-monitor coordinates and `virtual_desktop` bounds.
- **Fix sketch:** When `post_capture_monitors` differs from `last_sent_monitors` in `daemon.rs:918-942`, also invoke `layout_sink(monitors.clone(), captured_frame.display_id)` (preserving the actively captured monitor ID). Blast radius: 1 file (`daemon.rs`, same loop as Card 1).
- **Recommended disposition:** `[next-phase]` — trivial paired fix alongside Card 1 in `daemon.rs`.

### Card 4 — Windows live resize causes spurious `scale_factor` flip-flop in `DisplayLayout`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/backends/windows.rs:1351-1399`, `1402-1427`
- **Impact:** Concrete runtime glitch (low) — applying a Windows live `ResizeRequest` with `scale_factor != OS_DPI` emits `DisplayLayout` with synthetic `scale_factor`, which is immediately reverted to OS DPI on the next frame when `reinitialize_live_session()` re-enumerates outputs.
- **Fix sketch:** Report the authoritative enumerated OS `scale_factor` from `enumerate_windows_outputs()` in `apply_live_resize_request` rather than stamping the unapplied requested `scale_factor` onto `refreshed_monitors` / `self.scale_factor`. Blast radius: 1 file (`backends/windows.rs`, same function as Card 1).
- **Recommended disposition:** `[next-phase]` — 5-line cleanup in the exact function (`apply_live_resize_request`) already touched by Card 1 (alternative: `[backlog]` if minimizing next-phase scope).

### Card 5 — Stand-in clamp test verifies wire frame size on a stale pre-resize `320x180` frame
- **Class:** `test defect`
- **Origin:** `coder`
- **Location:** `perigee_host` — `crates/perigee-host/src/daemon.rs:4065-4076`
- **Impact:** `synthetic/test-only` (medium test coverage gap) — `test_resize_request_rejects_invalid_and_clamps_standin_bounds` checks `encoded_bytes.len() < MAX_WIRE_FRAME_BYTES` on the first `video_rx.recv()` item (stale queued `320x180` frame) without waiting for a post-resize frame.
- **Fix sketch:** Loop `video_rx.recv()` with a bounded deadline until a frame with `(v.width, v.height) != (STANDIN_FRAME_WIDTH, STANDIN_FRAME_HEIGHT)` (specifically `960x540` after `fit_raw_frame` decimation of `1920x1080`) arrives, then assert `encoded_bytes.len() < MAX_WIRE_FRAME_BYTES`. Blast radius: 1 test in `daemon.rs`.
- **Recommended disposition:** `[next-phase]` — same file (`daemon.rs`) as Cards 1 & 3; closes a false-positive test gap.

### Card 6 — Async `resize_forwarder` silently drops resize requests when `wire_tx` is transiently full
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_cli` + `perigee_tui` — `crates/perigee-cli/src/main.rs:389-401`, `crates/perigee-tui/src/runner.rs:158-170`
- **Impact:** Concrete runtime edge case (low) — under bursty input/clipboard saturation of `wire_tx`, `try_send_resize_request` drops a resize that `ViewerViewportState` already marked in `last_sent_resize`, preventing retry until the user resizes again.
- **Fix sketch:** Replace `bridge.pipeline.try_send_resize_request(...)` with `let _ = bridge.pipeline.send_resize_request(...).await;` inside both async `resize_forwarder` tasks (preserving non-blocking `winit` thread behavior because `window_resize_rx` decouples the UI thread). Blast radius: 2 files (`main.rs`, `runner.rs`).
- **Recommended disposition:** `[backlog]` — low-probability backpressure edge case; non-regression.

### Card 7 — TUI omits `Scaling` mode in compact wide details (`84x18..24`) and narrow details (`60..=83` cols)
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_tui` (`perigee_cli`) — `crates/perigee-tui/src/ui.rs:330-358`, `401-475`
- **Impact:** Concrete UX limitation (low) — on `< 84` columns or short wide terminals (`84x18..24`), `Scaling` mode is hidden from the details pane (still editable via `E` modal and visible via `perigee profile list` or `100x28` wide details).
- **Fix sketch:** Append compact `Scale:Nat`/`Scale:Fit` (or a 7th row in `compact_lines` when `inner.height >= 7`) in `render_details_wide` and include compact scaling token in `render_details_narrow` when width permits, keeping `Local Node Key:` unclipped. Blast radius: 1 file (`ui.rs`).
- **Recommended disposition:** `[backlog]` — non-regression UX polish; Edit modal and CLI list expose the setting.

## Handoff

- **Verdict:** PASS WITH FOLLOW-UPS (`728097c0..9a3f1ffc`, Steps `20A`–`20G` met; 0 regressions, 0 deferrals, 0 amendments).
- **Nebulous stage:** `production` (unchanged; `TASK-0233` `v0.1.0-rc1` and `production -> post_production` stay held until Phase 20b + `[USER] 20H`).
- **Next-phase (`production/perigee_host`, pending):**
  - `BUG-0134` (`high`): Multi-monitor non-primary capture resizes wrong monitor (`window.rs:554-560`) and misdirects host `layout_sink` input (`daemon.rs:819-834`, `windows.rs:1396`).
  - `BUG-0135` (`medium`): `vkms` virtual-display `width`/`height`/`refresh_rate_hz` silently ignored during configfs provisioning (`headless.rs:233-350`, `host.rs:946-965`).
  - `BUG-0136` (`medium`): External OS monitor layout changes do not refresh host `layout_sink` (`daemon.rs:918-942`).
  - `TASK-0262` (`medium`): Harden `test_resize_request_rejects_invalid_and_clamps_standin_bounds` to assert post-resize clamped frame (`daemon.rs:4065-4076`).
  - `BUG-0137` (`low`): Windows live `apply_live_resize_request` causes spurious `scale_factor` flip-flop in `DisplayLayout` (`windows.rs:1351-1427`).
- **Backlog (`backlog/perigee_cli`, pending):**
  - `BUG-0138` (`low`): Async `resize_forwarder` silently drops resize commands on full `wire_tx` (`main.rs:393`, `runner.rs:162`).
  - `BUG-0139` (`low`): TUI omits `Scaling` mode in compact wide (`84x18..24`) and narrow (`<84` cols) details (`ui.rs:330-358`, `401-475`).
- **Closed `Advances:` items:** None (`FEAT-0008` remains `open` pending Phase 20b + `[USER] 20H`).
- **Deferred steps to re-split:** None.
- **Decisions for next `phase-plan`:** Choose `BUG-0135` strategy (write synthesized 128-byte EDID when kernel exposes `connectors/connector0/edid` + honest fallback message, vs honest non-EDID reporting) and keep `[USER] 20H` after Phase 20b code fixes.


