## Problem Description
Imported from roadmap step `STEP 21BD`: Cache pre-decode initial keyframe on Linux GstreamerVideoDecoder and require successful software probe before switching off vah264dec/vaav1dec on pre-decode stalls or pipeline errors, with corrupt-preservation and stalled-HW-fallback tests (BUG-0145, FEAT-0010)
- Step ID: `STEP 21BD`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `crates/perigee-client/src/decode.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
