## Problem Description
crates/perigee-tui/src/ui.rs:601-641 — render_confirm_delete_modal renders Name and Host inside fixed centered_rect(area, 60, 9) (58x7 inner) with Wrap { trim: false } and no single-line clamping, pushing the Confirm/Cancel action hint past row 7 when the selected profile has a long friendly_name and host_address. Fix: clamp friendly_name and host_address with window_single_line.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
