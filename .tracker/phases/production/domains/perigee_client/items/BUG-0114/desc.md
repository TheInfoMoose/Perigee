## Problem Description
crates/perigee-client/src/decode_mf.rs:1297-1350 (decode_on_worker). If a failing hardware MF decoder accepts keyframe 1 and returns NeedMoreInput (has_decoded_frame stays false) and then errors on P-frame 2 (is_keyframe == false), classify_mf_decode_error returns ResetActive instead of disabling hardware. *allow_hardware remains true, so LossReport triggers a fresh keyframe that reopens the same broken HW MFT in an infinite loop. Fix: track saw_keyframe_since_open and disable *allow_hardware when a HW MFT fails before any decoded frame after accepting a keyframe.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
