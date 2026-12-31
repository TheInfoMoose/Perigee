## Problem Description
Imported from roadmap step `STEP 20BB`: Track captured monitor ID for layout_sink on resize (BUG-0134) and external OS layout changes (BUG-0136), and harden test_resize_request_rejects_invalid_and_clamps_standin_bounds (TASK-0262, FEAT-0008)
- Step ID: `STEP 20BB`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
