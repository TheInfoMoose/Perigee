## Problem Description
crates/perigee-ui/src/drawers.rs:380,387: view_trust_settings_panel switched status_message and error_message to wrapped_prose_text, but no test asserts word-boundary wrapping on their rendered text. test_settings_trust_wrapped_text_fits_below_529px_viewport (drawers.rs:1070-1114) only checks horizontal bounding-box containment, and test_wrap_prose_lines_preserves_word_boundaries_across_drawer_headers (drawers.rs:1404-1568) tests drawer headers only, so reverting lines 380 and 387 to wrapped_text passes all tests. Add rendered-text assertions for wrapped Trust status_message and error_message lines in drawers.rs tests.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
