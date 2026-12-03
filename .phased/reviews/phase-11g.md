# Phase 11g review

Range: `390f76851392f334fe037597161e67210c3b449d..97c63fa92ee6cfc177833cd586c02414ffee421b`

## Independent pass

Changed code files in range:
- `crates/perigee-ui/src/drawers.rs` (lines 1570–1697: adds `drawers::tests::test_trust_feedback_messages_wrap_on_word_boundaries`; zero production code lines changed)

### Findings

None.

### What was traced

- **Diff & regressions:** Verified full diff of `crates/perigee-ui/src/drawers.rs` against base `390f76851392f334fe037597161e67210c3b449d`. Only a unit test was added; no production code or existing test assertions were altered or weakened.
- **Wrapping & layout math:** Traced `view_trust_settings_panel` (`drawers.rs:379-392`), `wrapped_prose_text`/`wrap_prose_lines` (`drawers.rs:74-131`), `trust_drawer_content_inner_width`/`trust_text_max_chars` (`drawers.rs:17-34`), and `vendor/libcosmic/src/layout.rs` (`CLASS_SETTINGS_DRAWER` lines 986–1006, `CLASS_DRAWER_CONTENT` lines 1314–1329, `WidgetNode::Text` measurement lines 328–331). Confirmed char limits (`32` at 1440px, `27` at 480px, `22` at 448px for 12px text) and confirmed `view_settings_drawer().layout_scene(...)` matches root `Application::view` drawer geometry because `CLASS_SETTINGS_DRAWER` uses `Position::Absolute` regardless of `is_root`.
- **Writers of trust feedback state:** Checked all writers of `trust_state.status_message` and `trust_state.error_message` across `crates/perigee-ui/src/trust.rs` and `crates/perigee-ui/src/app.rs`. Both fields render independently in `view_trust_settings_panel`.
- **Test rigor:** Verified `test_trust_feedback_messages_wrap_on_word_boundaries` drives `PerigeeApp::update` (`OpenSettingsDrawer`, `SelectSettingsSection(Trust)`, `WindowResized`) and asserts both exact adjacent wrapped lines via `collect_text()` (word boundaries at 1440/480/448 plus overlong-token hard wrap of `workstation.example.com` -> `workstation.example.co` / `m` at 448) and inner-bound containment of matching `WidgetNode::Text` boxes inside `perigee-drawer-content` via `layout_scene`. Confirmed reverting `wrapped_prose_text` to `wrapped_text` or unwrapped `text` would fail the test. (Note: lines 1644–1650 assert `line == line.trim()` on the expected slices rather than the matched rendered slice, which is redundant with the exact window equality assertions above it but does not permit false passes.)
- **Sensitive data:** Verified test fixture uses RFC 2606 placeholder `workstation.example.com` and generic strings; no real hosts, IPs, emails, tokens, or internal paths.
- **Verification commands run:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test -p perigee-ui --all-targets --locked` (all 39 lib tests + 1 bin test passed).

### What was not checked

- Non-`perigee-ui` workspace test crates (untouched in this phase; workspace-wide clippy passed).
- Live GUI/GPU rasterization and visual glyph rendering at runtime.
- Drawer layout behavior below 448px viewport width (outside the diff's test matrix; `CLASS_DRAWER_NAV` + `CLASS_DRAWER_CONTENT` min widths sum to the 448px drawer inner width).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
- **STEP 11GA (`TASK-0170`, commits `fab15af` / `97c63fa`, `Advances: BUG-0063`):**
  - Contract item 1: `test_trust_feedback_messages_wrap_on_word_boundaries` added in `crates/perigee-ui/src/drawers.rs` (`mod tests`), constructs `PerigeeApp::new(Core::new())` with a temp config dir cleaned up at the end, opens Settings drawer, selects `SettingsSection::Trust`, and sets the exact `status_message` and `error_message` strings specified.
  - Contract item 2: Resizes via `Message::WindowResized(width, height)` across `(1440, 900)`, `(480, 600)`, and `(448, 600)`, calls `app.view_settings_drawer().collect_text()`, and asserts the exact hardcoded adjacent slices via `.windows(...).any(...)` without calling `wrap_prose_lines`, `wrap_text_lines`, or `trust_text_max_chars`.
  - Contract item 3: Asserts `line == line.trim()` for every expected status and error line across all three viewports (matches Contract item 3 verbatim; note in Independent pass remains unchanged).
  - Contract item 4: Calls `app.view_settings_drawer().layout_scene(width as f32, height as f32)`, locates `perigee-drawer-content`, and asserts matching `WidgetNode::Text` boxes (`b.id > content.id`) exist and fit within `[content.x + 14.0 - 0.5, content.x + content.width - 14.0 + 0.5]` and `<= width as f32`.
  - Must still work: Verified full `cargo test --workspace --all-targets --locked` exits `0` post-seal alongside `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`.
  - Scope lock respected: `crates/perigee-ui/src/drawers.rs` only; zero production code lines modified.

### Deviations, deferrals, and amendments
- **Unmet contract items:** None.
- **Unrequested changes:** None.
- **Validator deviations:** None (`step_id_11GA` passed phased checklist 1–7 on round 2).
- **Deferrals / amendments:** None in Phase 11g.

### Independent finding origins & tracker mapping
None (0 independent findings; 0 new neb items filed).

### Advances items ready to close
- `BUG-0063`: `test_trust_feedback_messages_wrap_on_word_boundaries` (`crates/perigee-ui/src/drawers.rs:1570-1697`) asserts rendered word-boundary wrapping (and overlong-token hard-wrap fallback at `448x600`) and inner padded bounds containment for distinct Trust `status_message` and `error_message` strings across `1440x900`, `480x600`, and `448x600`.

## Handoff
- **Verdict:** PASS (all Phase 11g contracts met; zero regressions; zero new findings).
- **Ready to close (after `approved`):** `BUG-0063`.
- **New pending items by priority:** None.
- **Pre-existing out-of-band items (unchanged):** `TASK-0067` (`.github/workflows/release.yml` workspace tests), `BUG-0057` (`vendor/libcosmic/src/layout.rs` sub-448px split drawer).
- **Deferred steps to re-split:** None.
- **Decisions for user:**
  - Approve closing `BUG-0063`.
  - Decide next phase focus (if any) once `BUG-0063` is closed — no remaining in-scope Phase 11 UI review bugs.
