## Problem Description
Extract a ViewerInputState helper decoupled from ActiveEventLoop in crates/perigee-client/src/window.rs (913-989) and test CursorMoved -> MouseInput -> input_tx and KeyboardInput exit-chord gating headlessly.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
