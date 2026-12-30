## Problem Description
Imported from roadmap step `STEP 20D`: Track inbound TopologyMessage monitor layouts and expose subscribe_topology, monitors, and outbound send_resize_request/try_send_resize_request on ClientSessionPipeline and ClientSession (FEAT-0008)
- Step ID: `STEP 20D`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `crates/perigee-client/src/{session.rs`
  - `connect.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
