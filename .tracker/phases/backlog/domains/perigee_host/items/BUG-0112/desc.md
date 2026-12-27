## Problem Description
crates/perigee-host/src/encoder_gst.rs:474-478 and sibling crates/perigee-host/src/encoder_mf.rs:943-947 use next_frame_number.is_multiple_of(keyframe_interval), triggering at 1-based frame 60 (frame_idx == 59), one frame before configured GOP=60 naturally emits on frame 61. On Linux av1enc (which ignores GstForceKeyUnit), encode_with_keyframe_retry tears down and rebuilds the pipeline every 59 frames. Fix: use (next_frame_number - 1).is_multiple_of(keyframe_interval).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
