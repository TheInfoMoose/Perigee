## Problem Description
Imported from roadmap step `STEP 22A`: Keep switched software decoder sticky while returning Err when cached-keyframe fallback fires on non-keyframe stalls/errors so ClientSessionPipeline emits LossReport (BUG-0147)
- Step ID: `STEP 22A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-client/src/decode.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
