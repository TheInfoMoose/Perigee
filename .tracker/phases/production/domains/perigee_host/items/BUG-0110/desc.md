## Problem Description
In crates/perigee-host/src/encoder_mf.rs:486-563 and sibling crates/perigee-client/src/decode_mf.rs:594-655, early ? returns after ActivateObject() skip item.activate.ShutdownObject(), leaking GPU/COM MFT instances during candidate probing. In encoder_mf.rs:974,993, returning is_keyframe || need_keyframe falsely tags delta frames as keyframes on the wire if MFSampleExtension_CleanPoint is 0. Fix: wrap activate in an RAII ShutdownObject guard disarmed on Ok, and report actual MFSampleExtension_CleanPoint (rebuilding/re-priming on forced-keyframe miss rather than OR-ing need_keyframe).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
