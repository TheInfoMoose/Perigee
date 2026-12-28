## Problem Description
crates/perigee-host/src/encoder_mf.rs:1318-1346 (encode_on_worker). Any pipelined/buffered MF encoder MFT emitting an earlier P-frame (CleanPoint==0) during a periodic keyframe_interval or LossReport triggers need_keyframe && !is_keyframe, destroying *active and reopening the MFT every ~1s while dropping in-flight frames. If an MFT both buffers >=1 frame and omits CleanPoint on its first output, *pending_keyframe = true + reopen livelocks with 0 emitted frames. Line 1331 uses ? on reopened.encode_nv12, bypassing HW->SW fallback. Fix: track in-flight buffered frames/keyframe window with a one-shot reopen guard and route reopen errors through HW->SW fallback.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
