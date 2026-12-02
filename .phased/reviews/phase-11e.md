# Phase 11e review

Range: `1402f988fc1433cb33eff86f005111805874144a..275751ebc0ae40ff4b371387956493ffb6ac4f8d`

Changed code files:
- `crates/perigee-host/src/windows_service.rs`
- `crates/perigee-ui/src/drawers.rs`

## Independent pass

### Traced areas
- `crates/perigee-host/src/windows_service.rs`: traced `ScmStatusTracker::transition` across all four `ServiceLifecycleState` variants (`StartPending`, `Running`, `StopPending`, `Stopped`), checkpoint progression, `win_scm::report_scm_status` / `service_control_handler` / `service_main` concurrency, `run_service_lifecycle`, and `test_scm_status_tracker_rejects_backward_transitions_after_stop_pending`. No defects found in the phase changes.
- `crates/perigee-ui/src/drawers.rs` and `vendor/libcosmic/src/layout.rs` / `raster.rs`: traced drawer container geometry and inner padding width across viewports (`< 448px`, `448..=489px`, `490..=563px`, `>= 564px` up to `3840px`), `identity_header` stacking breakpoint (`inner_width < 194.0`, i.e., `vw <= 489px` vs `vw >= 490px`, where the horizontal row measures `101.92 + 8.0 + 83.5 = 193.42px`), Settings and Help header wrapping, all Trust panel children, sensitive-data placeholders, and unit tests.
- Ran `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test -p perigee-host -p perigee-ui --all-targets --locked` (all green).

### Findings

1. **`crates/perigee-ui/src/drawers.rs:173-179`, `crates/perigee-ui/src/drawers.rs:360-370`, `crates/perigee-ui/src/drawers.rs:36-59`** (`regression`)
   - **Trigger:** Open the Settings drawer on `Resolution | Scaling` at any desktop viewport width `>= 564px` (including default `1440x900` and `3840x2160`), or open Settings/Help drawers at narrower viewports (`448..=563px`).
   - **Effect:** `view_settings_drawer` and `view_help_drawer` pass prose headers (`"Settings: ..."`, `"Help: ..."`) to `wrapped_text`, which calls the hard character-count slicer `wrap_text_lines` (originally built for 64-char hex keys). Because `trust_drawer_content_inner_width(vw)` caps at `268.0px` for `vw >= 564` and `trust_text_max_chars(vw, 16)` computes `floor(268.0 / (16 * 0.56)) = 29`, `"Settings: Resolution | Scaling"` (30 chars) is split mid-word into `"Settings: Resolution | Scalin"` and an orphan `"g"` on a second line at every desktop resolution `>= 564px` (at `<base>` it rendered intact as a single line). Across `448..=563px`, every wrapped header splits mid-word and can emit leading spaces on continuation lines (e.g., at `480px` (`max_chars = 20`): `"Help: Troubleshootin"` / `"g"`, `"Help: Feature Reques"` / `"t"`, `"Settings: Trust & Id"` / `"entity"`, `"Settings: Resolution"` / `" | Scaling"`; at `448px` (`max_chars = 16`): `"Settings: Genera"` / `"l"`, `"Settings: Keyboa"` / `"rd"`, `"Settings: Resolu"` / `"tion | Scaling"`, `"Help: Documentat"` / `"ion"`).

2. **`crates/perigee-ui/src/drawers.rs:429-441`** (`test defect`)
   - **Trigger:** Running `test_settings_drawer_navigation_and_visibility` if `trust_text_max_chars` or header wrapping regresses (e.g., wrapping at `1` char per line or splitting words mid-word).
   - **Effect:** The existing exact-header assertion `drawer_labels.iter().any(|t| t == expected_header)` was replaced by computing `expected_lines = wrap_text_lines(expected_header, trust_text_max_chars(app.core.window_width, 16))` — reusing the exact production helpers under test — and checking each slice independently anywhere in `drawer_labels` without ordering or adjacency. This tautology passes even if `trust_text_max_chars` collapses to `1`, and it masked Finding 1 (`"Settings: Resolution | Scalin"` + `"g"` at default `1440x900`).

3. **`crates/perigee-ui/src/drawers.rs:202-226`, `crates/perigee-ui/src/drawers.rs:1020-1152`** (`test defect`)
   - **Trigger:** Changing the `identity_header` condition at line 202 to always stack (`true`), or regressing the Trust panel's scrollable wrapper / `"Close"` button placement at `480x600` or `448x600`.
   - **Effect:** No test asserts that `"Node Identity"` and `"Refresh"` remain side-by-side in a horizontal row at `>= 490px` (e.g., `490x600`, `800x600`, `1440x900`) or verifies the `489px`/`490px` breakpoint. Additionally, the rewrite of `test_settings_trust_wrapped_text_fits_below_529px_viewport` removed the previous assertions verifying `WidgetNode::Scrollable` inside `perigee-drawer-content` and the `"Close"` button after the scrollable at `480x600` and `448x600`.

4. **`vendor/libcosmic/src/layout.rs:986-1006`, `vendor/libcosmic/src/layout.rs:1298-1329`** (`old bug`)
   - **Trigger:** Opening Settings or Help drawers at viewport width `< 448px` (e.g., `400x600`, `320x600`).
   - **Effect:** `CLASS_DRAWER_NAV` (`200px`, `flex_shrink: 0`) + `row` gap (`12px`) + `CLASS_DRAWER_CONTENT` (`min_size.width = 180px`) + drawer padding (`32px`) totals `424px`, while `drawer_w = vw - 24px`. For `vw < 448px`, `perigee-drawer-content` overflows the drawer's right padding; for `vw < 432px`, it overflows the viewport right edge (`x + width > vw`). Untouched in this phase.

### Not checked
- Compiling or running `#[cfg(target_os = "windows")] mod win_scm` in `crates/perigee-host/src/windows_service.rs` on a Windows target (reviewed on Linux; Windows FFI compilation and live SCM service registration/control dispatch were not executed).
- Live window / GPU rendering of Settings and Help drawers (verified via Taffy `layout_scene` and `raster.rs` metric inspection only).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step compliance
- **STEP 11EA (`TASK-0166`, `crates/perigee-host/src/windows_service.rs`, advances `BUG-0059`):** Met. All 4 `Contract & Behavior` requirements, `Must still work` invariants, and `test_scm_status_tracker_rejects_backward_transitions_after_stop_pending` were implemented within `[SCOPE_LOCK]`. Passed Orrery Round 1 with zero deferrals or amendments. `BUG-0059` is ready to close.
- **STEP 11EB (`TASK-0167`, `crates/perigee-ui/src/drawers.rs`, advances `BUG-0056`, `BUG-0058`):** Met as written in the contract. All 3 `Contract & Behavior` items, `Must still work` checks, tightened `test_settings_trust_wrapped_text_fits_below_529px_viewport`, and `test_settings_and_help_drawer_headers_fit_inner_width_across_viewports` were implemented within `[SCOPE_LOCK]` and passed Orrery Round 1 with zero deferrals or amendments. However, the contract's prescribed use of hard-character `wrap_text_lines` on prose headings and the rewritten tests introduced/missed the low-severity findings below (not withdrawn or downgraded because the plan requested them). `BUG-0056` and `BUG-0058` are satisfied on layout bounds and inner-padding assertions; follow-up items `BUG-0060`, `BUG-0061`, and `BUG-0062` track the remaining polish and test gaps.

### Deviations, deferrals, and amendments
- **Unmet `Contract & Behavior` / `Must still work`:** None.
- **Unrequested changes:** None.
- **Validator misses:** Validator confirmed checklist 1–7 on both steps; did not flag the dropped `WidgetNode::Scrollable` / post-scrollable `"Close"` checks in `test_settings_trust_wrapped_text_fits_below_529px_viewport` or the mid-word `"Scalin"`/`"g"` split prescribed by STEP 11EB.
- **Deferrals / Amendments:** None in Phase 11e.

### Independent findings — origin & tracker mapping
| # | Finding | Class | Origin | Tracker |
| :-: | :--- | :--- | :--- | :--- |
| 1 | `crates/perigee-ui/src/drawers.rs:36-59,173-179,360-370` — Hard-character slicing splits Settings/Help headers mid-word (`"Settings: Resolution | Scalin"` + `"g"` at `>= 564px`; mid-word splits and leading spaces at `448..=563px`) | `regression` | `plan` | `BUG-0060` (new, pending, low) |
| 2 | `crates/perigee-ui/src/drawers.rs:429-441` — `test_settings_drawer_navigation_and_visibility` mirrors production `wrap_text_lines` + `trust_text_max_chars` without ordering/adjacency | `test defect` | `plan` | `BUG-0061` (new, pending, low) |
| 3 | `crates/perigee-ui/src/drawers.rs:202-226,1020-1152` — Missing horizontal-row (`>= 490px`) / breakpoint (`489`/`490`) test coverage and dropped `Scrollable` / post-scrollable `"Close"` assertions at `480x600`/`448x600` | `test defect` | `plan` + `coder` | `BUG-0062` (new, pending, low) |
| 4 | `vendor/libcosmic/src/layout.rs:986-1006,1298-1329` — Split drawer overflows drawer/viewport below `448px` | `old bug` | `pre-existing` | `BUG-0057` (existing, pending, low) |

## Handoff
- **Verdict:** PASS WITH FOLLOW-UPS (all Phase 11e contract steps and workspace gates pass; 3 low-severity UI follow-ups filed from STEP 11EB).
- **Advances ready to close (pending user approval):** `BUG-0059` (STEP 11EA), `BUG-0056` & `BUG-0058` (STEP 11EB).
- **New pending items (low):**
  - `BUG-0060` (`perigee_ui`): Word-wrap prose Settings/Help drawer headers instead of hard-slicing mid-word (`"Settings: Resolution | Scalin"` + `"g"` at `>= 564px`, mid-word splits at `448..=563px`).
  - `BUG-0061` (`perigee_ui`): Replace tautological `wrap_text_lines`/`trust_text_max_chars` mirror assertion in `test_settings_drawer_navigation_and_visibility`.
  - `BUG-0062` (`perigee_ui`): Assert horizontal `"Node Identity"` + `"Refresh"` row at `>= 490px` (and `489`/`490` breakpoint) and restore `WidgetNode::Scrollable` + post-scrollable `"Close"` assertions at `480x600`/`448x600`.
- **Pre-existing out-of-band items (unchanged):** `BUG-0057` (`libcosmic`, sub-448px drawer layout in `vendor/*`), `TASK-0067` remainder (`.github/workflows/release.yml`).
- **Deferred steps to re-split:** None.
- **Decisions for user:**
  1. Approve closing `BUG-0059`, `BUG-0056`, and `BUG-0058`.
  2. Decide whether to schedule a polish step for `BUG-0060`–`BUG-0062` or move on to the next roadmap phase / out-of-band `vendor/*` & `.github/*` work.
