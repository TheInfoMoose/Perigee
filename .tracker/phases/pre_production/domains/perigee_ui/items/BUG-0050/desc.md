## Problem Description
In crates/perigee-ui/src/drawers.rs:141-229, CLASS_SETTINGS_DRAWER caps width at 540px (268px inner width for CLASS_DRAWER_CONTENT), while Text and TextInput use flex_shrink: 0.0. The 64-char node_key_hex (430px), entry key_hex (394px), segmented buttons (275px), and 64-char key_input (420px) all overflow right; each entry row places the Remove button at viewport_w + 104px (unclickable at every viewport width), and there is no vertical scroll for multiple entries. Also tighten test_settings_trust_section_narrow_viewport_and_long_text_layout (drawers.rs:635-691) to assert child widget bounds stay inside perigee-drawer-content and the viewport.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
