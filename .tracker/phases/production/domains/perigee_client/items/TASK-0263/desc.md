## Problem Description
Imported from roadmap step `STEP 20BA`: Propagate VideoFrameMessage.monitor_id through DecodedFrameSurface and prefer streamed frame.monitor_id over primary fallback in ViewerViewportState (BUG-0134, FEAT-0008)
- Step ID: `STEP 20BA`
- Command: `/boost`
- Roadmap order: 1
- Target files:
  - `crates/perigee-client/src/{render.rs`
  - `decode.rs`
  - `decode_mf.rs`
  - `session.rs`
  - `window.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
