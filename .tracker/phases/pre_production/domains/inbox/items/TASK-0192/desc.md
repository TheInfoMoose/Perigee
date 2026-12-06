## Problem Description
Imported from roadmap step `STEP 13BD`: Make outbound WireMessage::Channel encode errors non-fatal in perigee-host and perigee-client outbound pumps, and seed host local clipboard before starting monitor (BUG-0078, BUG-0081)
- Step ID: `STEP 13BD`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-client/src/bridge.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
