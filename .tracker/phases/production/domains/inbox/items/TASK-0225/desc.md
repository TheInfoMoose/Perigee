## Problem Description
Imported from roadmap step `STEP 18A`: Close Phase 17b high-severity Media Foundation defects: pipelined keyframe window + one-shot reopen guard + HW→SW fallback on reopen error in encoder_mf.rs (BUG-0113) and saw_keyframe_since_open HW→SW fallback in decode_mf.rs (BUG-0114)
- Step ID: `STEP 18A`
- Command: `/boost`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/encoder_mf.rs`
  - `crates/perigee-client/src/decode_mf.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
