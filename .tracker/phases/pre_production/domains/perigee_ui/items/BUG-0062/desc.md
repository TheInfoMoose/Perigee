## Problem Description
crates/perigee-ui/src/drawers.rs:202-226,1020-1152: No test verifies that Trust 'Node Identity' and 'Refresh' stay side-by-side in a horizontal row at >= 490px (or tests the 489px/490px breakpoint), so always-stacking would pass all tests. Additionally, rewriting test_settings_trust_wrapped_text_fits_below_529px_viewport dropped the explicit WidgetNode::Scrollable and post-scrollable 'Close' button assertions at 480x600 and 448x600. Restore Scrollable/Close assertions at 480x600 and 448x600 and assert horizontal vs stacked geometry across the 489px/490px breakpoint.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
