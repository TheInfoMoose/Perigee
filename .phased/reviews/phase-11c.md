# Phase 11c review

- **Range:** `1666f3bddf5105e2a7da7a6ba4fd45ea20d860bc..a15259504ac90d4148abb14aa26d74b5adb7c421`
- **Changed code files:**
  - `crates/perigee-host/src/windows_service.rs`
  - `crates/perigee-ui/src/app.rs`
  - `crates/perigee-ui/src/drawers.rs`
  - `crates/perigee-ui/src/trust.rs`

## Independent pass

### Findings

1. **`crates/perigee-host/src/windows_service.rs:216-267, 277, 356-359` — `SERVICE_STOP_PENDING` can race after `SERVICE_STOPPED` on error exit (`new defect`, low)**
   - **Trigger:** `bind_host` or `run_host` exits with an error (so `scm.stop_pending_reported` is still `false`), `run_service_lifecycle` calls `report_scm_status(ServiceLifecycleState::Stopped { exit_code: 1 })`, and an in-flight `service_control_handler(SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN)` acquires `SCM_STATUS_STATE` before `service_main` returns and drops `_cleanup`.
   - **Effect:** `report_scm_status` neither clears `SCM_STATUS_STATE` nor marks `scm.stop_pending_reported = true` (or a `stopped` flag) when reporting `Stopped`, so the racing control handler can call `SetServiceStatus(SERVICE_STOP_PENDING)` *after* `SERVICE_STOPPED` has already been reported.

2. **`crates/perigee-ui/src/drawers.rs:15, 194-201, 231-232, 276, 279` — Fixed `TRUST_TEXT_MAX_CHARS = 32` overflows `perigee-drawer-content` on viewports narrower than `529px` (`new defect`, low)**
   - **Trigger:** Opening Settings → Trust & Identity with a `>= 32`-character label (or 64-char hex key / long status or error message) at a viewport width below `529px` (e.g. `448px..528px`, where `CLASS_SETTINGS_DRAWER` shrinks to `viewport_width - 24` while `CLASS_DRAWER_NAV` stays fixed at `200px`).
   - **Effect:** `CLASS_DRAWER_CONTENT` inner width drops below `232.96px` (`32 * 13 * 0.56` for size-13 labels; below `511px` it also drops below `215.04px` for size-12 node key/status/error text), so 32-char wrapped lines overflow the content pane horizontally. At `>= 529px` (including `800x600` and `1440x900`), all wrapped text, tabs, form rows, and buttons fit within bounds.

### What was traced and verified clean
- `crates/perigee-host/src/windows_service.rs`: `run_service_lifecycle` concurrency (`biased;` `tokio::select!` on `shutdown_rx.wait_for` and `run_fut`), pre-signaled `shutdown_rx` handling, dropped-sender handling (does not spin or emit spurious `StopPending`), `ServiceStateCleanup` RAII guard, and unit tests (`cargo test -p perigee-host --lib --locked`: 122 passed).
- `crates/perigee-ui/src/trust.rs`: `TrustUiState::remove_entry` dispatch (`KnownHosts` -> `TrustedKeys::remove_label`, `TrustedClients` -> `TrustedKeys::remove`), empty-label validation, sibling-label preservation on disk and in memory, and unit tests.
- `crates/perigee-ui/src/app.rs`: `Message::OpenSettingsDrawer` reloading `trust_state` when `SettingsSection::Trust` is active, `Message::RemoveTrustedEntry` threading `label`, and all writers of `settings_drawer_open` / `SettingsSection::Trust`.
- `crates/perigee-ui/src/drawers.rs`: `wrap_text_lines` UTF-8 safety (char-based chunking, empty string handling), `scrollable(self.view_trust_settings_panel())`, `CLASS_MODAL_TABS`, `CLASS_FORM_ROW`, layout geometry at `800x600` and `1440x900`, and unit tests (`cargo test -p perigee-ui --lib --locked`: 33 passed).
- Sensitive data check across all four diffs: only RFC 5737 TEST-NET-1 addresses (`192.0.2.x`), `example.com`, and `testuser-*` placeholders.

### Not checked
- Windows compilation and runtime SCM execution of `#[cfg(target_os = "windows")] mod win_scm` in `crates/perigee-host/src/windows_service.rs` (Linux host).
- Interactive scroll-wheel and hit-test behavior inside the Settings Trust `Scrollable` when embedded in the full `Application::view(&app)` shell (alongside the main workspace `Scrollable`).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
- **STEP 11CA (`TASK-0161`, `BUG-0053`):** All `Contract & Behavior`, `Must still work`, and `Tests` requirements met. `run_service_lifecycle` observes `shutdown_rx` concurrently and reports `StopPending` before teardown completes; `win_scm` shares `SCM_STATUS_STATE` with `ServiceStateCleanup` RAII guard and deduplicates `StopPending`.
- **STEP 11CB (`TASK-0162`, `BUG-0051`, `BUG-0052`):** All `Contract & Behavior`, `Must still work`, and `Tests` requirements met. `TrustUiState::remove_entry` uses `TrustedKeys::remove_label` for `KnownHosts` (preserving sibling labels) and `TrustedKeys::remove` for `TrustedClients`; `Message::OpenSettingsDrawer` reloads `trust_state` when `SettingsSection::Trust` is active.
- **STEP 11CC (`TASK-0163`, `BUG-0050`, `FEAT-0003`):** All `Contract & Behavior`, `Must still work`, and `Tests` requirements met. `view_trust_settings_panel` is wrapped in `scrollable(...)`, tabs use `CLASS_MODAL_TABS`, inputs use `CLASS_FORM_ROW`, entries stack vertically with 32-char wrapped text, and `test_settings_trust_section_narrow_viewport_and_long_text_layout` verifies all child bounds at `800x600` plus 8-entry vertical containment.
- **Deferrals / Amendments / Unrequested changes:** None. All 3 steps committed cleanly within scope.

### Independent findings origin & tracker mapping
| # | Finding | Class | Origin | Severity | Filed ID |
| :-: | :--- | :--- | :--- | :--- | :--- |
| 1 | `win_scm::report_scm_status` allows `SERVICE_STOP_PENDING` after `SERVICE_STOPPED` on error exit | `new defect` | `coder` | `low` | `BUG-0054` (pending) |
| 2 | Fixed `TRUST_TEXT_MAX_CHARS = 32` overflows `perigee-drawer-content` on viewports `< 529px` | `new defect` | `plan` | `low` | `BUG-0055` (pending) |

### Items ready to close (pending user `approved`)
- `BUG-0053` (closed by STEP 11CA)
- `BUG-0051` (closed by STEP 11CB)
- `BUG-0052` (closed by STEP 11CB)
- `BUG-0050` (closed by STEP 11CC)
- `FEAT-0003` (all Phase 11b + 11c UI trust & identity requirements complete)

## Handoff

- **Verdict:** **PASS** (with 2 low-severity follow-ups; zero regressions, zero deferrals, zero amendments).
- **Close on approval:** `BUG-0050`, `BUG-0051`, `BUG-0052`, `BUG-0053`, `FEAT-0003`.
- **New pending items (by priority):**
  - Low: `BUG-0054` (`perigee_host`: clear `SCM_STATUS_STATE` or mark stopped in `win_scm::report_scm_status` on `Stopped`).
  - Low: `BUG-0055` (`perigee_ui`: adapt `TRUST_TEXT_MAX_CHARS` below `529px` viewport width).
- **Deferred steps to re-split:** None.
- **Not checked:** Windows compilation/runtime of `#[cfg(target_os = "windows")] mod win_scm`; live scroll-wheel + hit-test inside Settings Trust `Scrollable` embedded in full `Application::view`.
- **Decisions for user:**
  1. Approve closing `BUG-0050`, `BUG-0051`, `BUG-0052`, `BUG-0053`, and `FEAT-0003`.
  2. Decide whether to batch low-severity `BUG-0054` / `BUG-0055` into a polish phase or leave pending alongside out-of-band `.github/workflows/release.yml` (`TASK-0067` remainder).
