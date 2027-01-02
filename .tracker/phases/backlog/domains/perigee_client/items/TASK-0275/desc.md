## Problem Description
In crates/perigee-client/src/decode.rs:627-659 and 750-764, decode() (whose should_fallback_to_software arm is now an identical subset of the following arm) and decode_optional()'s DecodeError::Pipeline branch were switched to try_software_fallback_probe without corrupt-keyframe HW-preservation unit tests. Fix: collapse the duplicate match arm in decode() and add unit tests verifying HW element preservation on corrupt keyframes through decode() and DecodeError::Pipeline.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
