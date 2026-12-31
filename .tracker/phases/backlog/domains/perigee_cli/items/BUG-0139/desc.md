## Problem Description
Phase 20 review Card 7: ui.rs:330-358 and 401-475 omit Scaling mode from compact_lines and render_details_narrow; only visible in 100x28 wide details or Edit modal.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
