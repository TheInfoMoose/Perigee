## Problem Description
Imported from roadmap step `STEP 18BA`: Gate pipelined Media Foundation encoder force_keyframe on awaiting_keyframe_window().is_none() via cross-platform MfKeyframePipelineState::should_force_keyframe_on_input + unit test (BUG-0118, advances BUG-0113, FEAT-0010)
- Step ID: `STEP 18BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/encoder_mf.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
