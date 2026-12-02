# Phase 11f review

Range: `5c34fc2f91f36017ba3f777d593571fdcb36637e..b86bfc887f335624168e050df31f1110d976090f`

## Independent pass

### Changed code files reviewed in full
- `crates/perigee-ui/src/drawers.rs` (only code file modified in range)

### Findings

1. **`crates/perigee-ui/src/drawers.rs:380,387`** — **`test defect`**
   - **Trigger:** Reverting the `status_message` (`drawers.rs:380`) or `error_message` (`drawers.rs:387`) calls in `PerigeeApp::view_trust_settings_panel` from `wrapped_prose_text` back to `wrapped_text`.
   - **Effect:** The entire `perigee-ui` test suite still passes. `test_settings_trust_wrapped_text_fits_below_529px_viewport` (`drawers.rs:1070-1114`) populates both fields with a 70-character feedback string, but only verifies bounding-box width containment (`b.x + b.width <= inner_right + 0.5`), which `wrapped_text` also satisfies via mid-word breaks. `test_wrap_prose_lines_preserves_word_boundaries_across_drawer_headers` (`drawers.rs:1404-1568`) asserts word-boundary wrapping only on Settings/Help drawer headers, not on Trust status/error messages.

### What was traced
- **`wrap_prose_lines` & `wrapped_prose_text` (`drawers.rs:74-131`):** Traced empty string, whitespace-only lines, `\n`/`\r\n` and blank-line preservation, `max_chars == 0` clamping (`max(1)`), multi-byte Unicode char counting (`.chars().count()`), exact-fit tokens (`== limit`), over-limit tokens (`> limit`) both as exact multiples of `limit` and with remainder followed by another short token, and guaranteed non-empty output `Vec`. No panics, overflows, or regressions found.
- **Call-site classification (`drawers.rs:234,265,290,327,332,380,387,425`):** Confirmed all multi-word prose sites (`Settings: ...`, `Help: ...`, stacked `"Node Identity"`, `status_message`, `error_message`) use `wrapped_prose_text`. Checked siblings in `drawers.rs` and `trust.rs`: `node_key_hex` (64-char hex / `"Not loaded"`), `entry.label` (validated whitespace-free in `trust.rs:96`), and `entry.key_hex` (64-char hex) appropriately remain on `wrapped_text`. `"No trusted entries"` (18 chars) fits inside the 152px content inner width at 448px.
- **Layout geometry & breakpoints (`drawers.rs:17-34,261-285` vs `vendor/libcosmic/src/layout.rs:328-408,564-608,986-1006,1298-1329`):** Verified `trust_drawer_content_inner_width` and `0.56` text-width factor match `libcosmic` across `1440x900`, `800x600`, `490x600` (`inner_w = 194.0` >= `193.42` row width), `489x600` (`inner_w = 193.0`, stacked), `480x600` (`inner_w = 184.0`), and `448x600` (`inner_w = 152.0`). Confirmed `vw < 448` drawer overflow is pre-existing in `vendor/libcosmic/src/layout.rs` (untouched in this phase).
- **Tests (`drawers.rs:475-497,1116-1312,1403-1568`):** Verified `test_settings_drawer_navigation_and_visibility` strengthened its assertion from self-referential `wrap_text_lines` calls to hardcoded adjacent line windows; `test_settings_trust_wrapped_text_fits_below_529px_viewport` exercises real `Scrollable` subtree bounds (`widget_subtree_count`) and `Close` button placement below `Scrollable` within 600px; `test_trust_identity_header_row_and_stack_breakpoint` pins the exact `490`/`489` breakpoint; no existing assertions were loosened or deleted.
- **Sensitive data & static checks:** No real IPs, hostnames, emails, tokens, or internal paths in diff. Ran `cargo fmt --all -- --check`, `cargo clippy -p perigee-ui --all-targets --locked -- -D warnings`, and `cargo test -p perigee-ui --all-targets --locked` (38 lib + 1 bin tests passed).

### What was not checked
- Full workspace `cargo clippy --workspace` / `cargo test --workspace` outside `perigee-ui` (only `crates/perigee-ui/src/drawers.rs` changed).
- Live GUI rendering / visual screenshot inspection in a Wayland/X11 window (verified via `LayoutScene` geometry and headless tests only).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
- **STEP 11FA (`TASK-0168`, commits `ddb85c1` / `091224b`, `BUG-0060`, `BUG-0061`):**
  - `wrap_prose_lines` and `wrapped_prose_text` match every rule in `Contract & Behavior` item 1 (`limit = max_chars.max(1)`, `\n` split, blank-line preservation, greedy word packing by `chars().count()`, `wrap_text_lines` hard-slice fallback for over-limit tokens retaining short final chunks in `current`, no leading/trailing whitespace).
  - All 5 prose call sites (`view_settings_drawer` header, `view_help_drawer` header, stacked `"Node Identity"` heading, Trust `status_message`, Trust `error_message`) switched to `wrapped_prose_text`; `node_key_hex`, `entry.label`, and `entry.key_hex` remain on `wrapped_text`.
  - `test_settings_drawer_navigation_and_visibility` removed `wrap_text_lines`/`trust_text_max_chars` and asserts explicit adjacent line slices via `.windows(...)` for all 6 non-Trust sections.
  - `test_wrap_prose_lines_preserves_word_boundaries_across_drawer_headers` covers all specified direct unit cases and `480x600`/`448x600` Settings and Help header integration cases.
  - Scope lock respected (`crates/perigee-ui/src/drawers.rs` only; no forbidden paths or forbidden symbols modified).
- **STEP 11FB (`TASK-0169`, commits `d361f41` / `b86bfc8`, `BUG-0062`):**
  - `test_settings_trust_wrapped_text_fits_below_529px_viewport` retains all existing inner-padding bounds assertions and restores `WidgetNode::Scrollable` subtree (`widget_subtree_count`, `WidgetNode::Text` descendant) and post-scrollable `"Close"` ordering/y-position/600px viewport checks at `480x600` and `448x600`.
  - `test_trust_identity_header_row_and_stack_breakpoint` asserts side-by-side horizontal geometry within inner padded bounds at `(490, 600)`, `(800, 600)`, `(1440, 900)` and vertically stacked left-aligned geometry within inner padded bounds at `(489, 600)`, `(480, 600)`, `(448, 600)`.
  - Scope lock respected (test-only additions in `crates/perigee-ui/src/drawers.rs`; production code untouched in `d361f41`).

### Deviations, deferrals, and amendments
- **Unmet contract items:** None.
- **Unrequested changes:** None.
- **Validator deviations:** None (both `step_id_11FA` and `step_id_11FB` passed checklist 1–7 on round 2).
- **Deferrals / amendments:** None in Phase 11f.

### Independent finding origins & tracker mapping
| Finding | Location | Class | Origin | Severity | Tracker ID |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | `crates/perigee-ui/src/drawers.rs:380,387` | `test defect` | `plan` (STEP 11FA switched `status_message`/`error_message` to `wrapped_prose_text` in Contract item 2, but `Tests:` specified header-only assertions) | `low` | `BUG-0063` (pending) |

### Advances items ready to close
- `BUG-0060`: Word-aware prose wrapping implemented for Settings/Help headers, narrow Trust heading, and Trust feedback; `"Settings: Resolution | Scaling"` wraps cleanly to `["Settings: Resolution |", "Scaling"]` at 1440px and across narrow viewports without mid-word splits or leading spaces.
- `BUG-0061`: `test_settings_drawer_navigation_and_visibility` now asserts hardcoded adjacent line slices without calling `wrap_text_lines` or `trust_text_max_chars`.
- `BUG-0062`: Restored `WidgetNode::Scrollable` and post-scrollable `"Close"` assertions at `480x600`/`448x600` and added `test_trust_identity_header_row_and_stack_breakpoint` across `489px`/`490px`.

## Handoff
- **Verdict:** PASS (all Phase 11f contracts met; zero regressions; 1 low-severity test gap filed).
- **Ready to close (after `approved`):** `BUG-0060`, `BUG-0061`, `BUG-0062`.
- **New pending items by priority:**
  - Low: `BUG-0063` — Trust `status_message` and `error_message` prose-wrapping call sites (`crates/perigee-ui/src/drawers.rs:380,387`) lack rendered word-boundary test assertions.
- **Pre-existing out-of-band items (unchanged):** `TASK-0067` (`.github/workflows/release.yml`), `BUG-0057` (`vendor/libcosmic/src/layout.rs` sub-448px split drawer).
- **Deferred steps to re-split:** None.
- **Decisions for user:**
  - Approve closing `BUG-0060`, `BUG-0061`, and `BUG-0062`.
  - Decide whether to address `BUG-0063` in a follow-up UI step or batch it with future UI work.
