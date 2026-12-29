## Problem Description
crates/perigee-tui/src/ui.rs:1327-1358 — test_estimate_wrapped_rows_and_wide_details_heights_20_to_24 asserts only the Local Node Key label across heights [20, 21, 24] without checking exact boundary height 84x22 (inner.height=11) or that the wrapped tail of app.local_node_key_hex() renders inside details_pane_rect.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
