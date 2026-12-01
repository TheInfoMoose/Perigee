# Phase 11d review

Range: `d6cff261aa02f6cd24e43df505b7e1b23d8d129b..c0abf11654ff60aecd3c143e04497253c2ca9b56`

Changed code files reviewed in full:
- `crates/perigee-host/src/windows_service.rs`
- `crates/perigee-ui/src/drawers.rs`

## Independent pass

### Traced areas
- `crates/perigee-host/src/windows_service.rs`: Traced `ScmStatusTracker::transition` state transitions, checkpoint monotonicity, `StopPending` deduplication, post-`Stopped` suppression, `win_scm::report_scm_status` mutex/handle/clear-on-`Stopped` behavior, lock ordering between `SCM_STATUS_STATE` and `SHUTDOWN_TX`, `ServiceStateCleanup` drop cleanup, `run_service_lifecycle` interleavings, and `crates/perigee-host/src/lib.rs` re-exports.
- `crates/perigee-ui/src/drawers.rs`: Traced `trust_drawer_content_inner_width` and `trust_text_max_chars` against `vendor/libcosmic/src/layout.rs` (`CLASS_SETTINGS_DRAWER`, `CLASS_DRAWER_NAV`, `CLASS_DRAWER_CONTENT`, `CLASS_MODAL_TABS`, `CLASS_FORM_ROW`, `WidgetNode::Text`, `WidgetNode::Button`, `WidgetNode::Scrollable`) and `vendor/libcosmic/src/raster.rs` (`GLYPH_ADVANCE`, `measure_text_width`) across viewport widths from `<200px` through `1440px`, plus `Core::window_width` propagation in `crates/perigee-ui/src/app.rs` and `vendor/libcosmic/src/runner.rs`.
- Verification commands run: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test -p perigee-host --locked windows_service` (9 passed), `cargo test -p perigee-ui --locked drawers` (8 passed).
- Sensitive data scan: No real hosts, IPs, credentials, tokens, emails, or internal paths found in either diff (tests use RFC 5737 `192.0.2.0/24`, `.example.com`, `testuser-desktop`, and synthetic repeated-byte hex keys).

### Findings

1. **`crates/perigee-ui/src/drawers.rs:174-179, 204-212, 347-349` — Unwrapped drawer headers and Trust header row overflow `perigee-drawer-content` at narrow viewports (`old bug`)**
   - **Trigger:** Open the Settings drawer on `Trust & Identity` (or `Resolution | Scaling`) or the Help drawer on `Troubleshooting` / `Feature Request` at viewports below `529px` (and for `Resolution | Scaling`, even at `1440px`).
   - **Effect:**
     - `text("Settings: Trust & Identity").size(16)` (`drawers.rs:174-179`) has estimated width `26 * 16 * 0.56 = 232.96px`, exceeding `perigee-drawer-content` inner width (`content.width - 28.0`) for all viewports `<= 528px` and overflowing its outer right edge (`content.x + content.width`) for all viewports `<= 500px` (by `34.96px` at `480px` and `66.96px` at `448px`).
     - `text("Settings: Resolution | Scaling").size(16)` (`30 * 16 * 0.56 = 268.8px`) exceeds inner width (`268.0px`) even at `1440px` and overflows the outer right edge at `<= 536px`.
     - Sibling in `view_help_drawer` (`drawers.rs:347-349`): `"Help: Troubleshooting"` and `"Help: Feature Request"` (`21 * 16 * 0.56 = 188.16px`) exceed inner width at `<= 484px` and overflow the outer right edge at `<= 456px`.
     - `row(8, vec![text("Node Identity").size(14), button("Refresh")])` (`drawers.rs:204-212`) has fixed leaf width `101.92 + 8.0 + 83.5 = 193.42px` (`flex_shrink: 0.0`), exceeding inner width at `<= 489px` and overflowing `perigee-drawer-content`'s outer right edge at `<= 461px` (by `27.42px` at `448px`, clipping the `Refresh` button horizontally under `Scrollable`'s `Overflow::Hidden`).

2. **`vendor/libcosmic/src/layout.rs:986-1006, 1298-1329` — Split drawer overflows itself and the viewport below `448px` (`old bug`)**
   - **Trigger:** Render `CLASS_SETTINGS_DRAWER` or `CLASS_HELP_DRAWER` at any viewport width `< 448px`.
   - **Effect:** For `200 <= vw <= 447`, `drawer_w = vw - 24` with `32px` padding leaves `vw - 56` for the row, while `CLASS_DRAWER_NAV` (`200px`, `flex_shrink: 0.0`) + `12px` gap + `CLASS_DRAWER_CONTENT` (`min_size.width: 180px`) require `392px`, pushing `perigee-drawer-content` past the right edge of the drawer and viewport (e.g., at `400px`, `content` spans `x = 252..432`). Below `200px`, `drawer_w` floors at `200px` and overflows the viewport directly.

3. **`crates/perigee-ui/src/drawers.rs:1018-1043` — Narrow-viewport Trust test checks outer content box width instead of inner padded width and skips sibling overflows (`test defect`)**
   - **Trigger:** Run `test_settings_trust_wrapped_text_fits_below_529px_viewport` at `480x600` and `448x600`.
   - **Effect:**
     - Line 1034 asserts `b.x + b.width <= content.x + content.width + 0.5`, ignoring `CLASS_DRAWER_CONTENT`'s `14.0px` right padding (`vendor/libcosmic/src/layout.rs:1327`). Since `b.x = content.x + 14.0`, wrapped text lines could overshoot `inner_width` by up to `14px` (~2 characters at 11–13px) and still pass this layout assertion.
     - Lines 1018–1025 filter only `WidgetNode::Text` strictly between `scrollable.id` and `close_btn.id` (unlike `test_settings_trust_section_narrow_viewport_and_long_text_layout` at lines 798–818), silently bypassing the overflowing `"Settings: Trust & Identity"` header (`b.id < scrollable.id`) and `"Refresh"` button (`WidgetNode::Button`).

4. **`crates/perigee-host/src/windows_service.rs:85-102` — `ScmStatusTracker::transition` permits backward transitions to `StartPending` / `Running` after `StopPending` (`new defect`)**
   - **Trigger:** Call `ScmStatusTracker::transition(ServiceLifecycleState::Running)` or `transition(ServiceLifecycleState::StartPending)` after `transition(ServiceLifecycleState::StopPending)` (before `Stopped`).
   - **Effect:** `transition` only guards on `self.stopped_reported` and does not check `self.stop_pending_reported` in the `StartPending` and `Running` arms, returning `Some(...)` and rolling state backward out of `StopPending` while leaving `stop_pending_reported = true` (which then suppresses any subsequent `StopPending`). In production Windows SCM execution, `dwControlsAccepted == 0` during `StartPending` normally prevents SCM from delivering `STOP`/`SHUTDOWN` before `Running`, so this is a low-severity state-machine invariant gap in the new public `ScmStatusTracker` API.

### What was not checked
- Cross-compilation or Windows execution of `#[cfg(target_os = "windows")] mod win_scm` in `crates/perigee-host/src/windows_service.rs` (reviewed statically on Linux only; no Windows target build or live SCM harness run).
- Full workspace test suite (`cargo test --workspace --locked`) outside `windows_service` and `drawers` unit tests.
- Live GPU/winit window rendering and visual inspection of the narrow-viewport Settings drawer.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
- **STEP 11DA (`TASK-0164`, `BUG-0054`):** All `Contract & Behavior`, `Must still work`, and `Tests` requirements met. `ScmStatusTracker` and `ScmStatusTransition` are platform-independent, suppress all reports after `Stopped`, deduplicate `StopPending`, and increment pending checkpoints monotonically; `win_scm::report_scm_status` delegates to `scm.tracker.transition(state)` and clears `*guard = None` on `Stopped`; both required unit tests pass alongside all 7 existing `windows_service` tests. Scope lock respected (`crates/perigee-host/src/windows_service.rs` only).
- **STEP 11DB (`TASK-0165`, `BUG-0055`):** All `Contract & Behavior`, `Must still work`, and `Tests` requirements met. `trust_drawer_content_inner_width` and `trust_text_max_chars` mirror `libcosmic`'s drawer layout math (treating `0` as `1440` and clamping to `1..=32`), all 5 `wrapped_text` calls in `view_trust_settings_panel` use `trust_text_max_chars(self.core.window_width, font_size)`, wide viewports (`0`, `800`, `1440`) keep the 32-char cap, and both required tests pass alongside all 6 existing `drawers` tests. Scope lock respected (`crates/perigee-ui/src/drawers.rs` only).
- **Deferrals / Amendments / Unrequested changes:** None. Both steps passed on first execution with no deferrals or amendments.

### Independent findings origin & tracker mapping
| # | Finding | Class | Origin | Severity | Filed ID |
| :-: | :--- | :--- | :--- | :--- | :--- |
| 1 | Unwrapped Settings/Help drawer headers and Trust `Node Identity` + `Refresh` row overflow `perigee-drawer-content` at narrow viewports (`drawers.rs:174-179, 204-212, 347-349`) | `old bug` | `pre-existing` | `low` | `BUG-0056` (pending) |
| 2 | Split drawer (`CLASS_SETTINGS_DRAWER` / `CLASS_HELP_DRAWER`) overflows drawer and viewport below `448px` (`vendor/libcosmic/src/layout.rs:986-1006, 1298-1329`) | `old bug` | `pre-existing` | `low` | `BUG-0057` (pending) |
| 3 | `test_settings_trust_wrapped_text_fits_below_529px_viewport` checks outer `content.x + content.width` instead of inner padded width and skips sibling overflows (`drawers.rs:1018-1043`) | `test defect` | `plan` | `low` | `BUG-0058` (pending) |
| 4 | `ScmStatusTracker::transition` permits backward `StartPending` / `Running` transitions after `StopPending` (`windows_service.rs:85-102`) | `new defect` | `plan` | `low` | `BUG-0059` (pending) |

### Items ready to close (pending user `approved`)
- `BUG-0054` (resolved by STEP 11DA)
- `BUG-0055` (resolved by STEP 11DB)

## Handoff

- **Verdict:** **PASS** (both Phase 11d steps met contracts with zero regressions, zero deferrals, zero amendments; 4 low-severity follow-ups filed).
- **Close on approval:** `BUG-0054` (STEP 11DA), `BUG-0055` (STEP 11DB).
- **New pending items (by priority):**
  - Low: `BUG-0056` (`perigee_ui`: wrap Settings/Help drawer headers and narrow-viewport Trust `"Node Identity" + "Refresh"` row).
  - Low: `BUG-0057` (`libcosmic`: split drawer overflows drawer/viewport below `448px`).
  - Low: `BUG-0058` (`perigee_ui`: tighten `test_settings_trust_wrapped_text_fits_below_529px_viewport` to check inner padded bounds).
  - Low: `BUG-0059` (`perigee_host`: reject backward `StartPending`/`Running` transitions after `StopPending` in `ScmStatusTracker`).
- **Deferred steps to re-split:** None.
- **Not checked:** Windows target compile/runtime of `#[cfg(target_os = "windows")] mod win_scm`; full workspace test run outside `windows_service`/`drawers`; live GPU/winit visual render.
- **Decisions for user:**
  1. Approve closing `BUG-0054` and `BUG-0055`.
  2. Decide whether to leave low-severity `BUG-0056`–`BUG-0059` in backlog or batch them alongside out-of-band `.github/workflows/release.yml` (`TASK-0067` remainder).
