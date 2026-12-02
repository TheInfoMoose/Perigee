## Problem Description
crates/perigee-ui/src/drawers.rs:429-441: test_settings_drawer_navigation_and_visibility computes expected_lines using the same wrap_text_lines(..., trust_text_max_chars(app.core.window_width, 16)) helpers as production code and checks each slice independently anywhere in drawer_labels without ordering or adjacency. It passes even if trust_text_max_chars collapses to 1 and masked the 'Settings: Resolution | Scalin'/'g' split at 1440x900. Assert explicit expected rendered header lines (or rejoined header text plus word-boundary expectations) without mirroring production wrapping helpers.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
