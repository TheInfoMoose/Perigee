## Problem Description
crates/perigee-host/src/encoder_mf.rs:1425-1470: keeping state.pending_keyframe = true while draining awaiting_keyframe_window passes force_keyframe = true into ActiveMft::encode_nv12 on every intermediate frame (D + 1 consecutive forced keyframes for pipeline depth D). Gate encode_nv12 force_keyframe on need_keyframe && state.keyframe_pipeline.awaiting_keyframe_window().is_none() with a cross-platform helper + unit test.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
