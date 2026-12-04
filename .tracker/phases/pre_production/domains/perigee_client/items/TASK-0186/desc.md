## Problem Description
Imported from roadmap step `STEP 13E`: Wire ClientSessionPipeline clipboard routing + cancellable monitor + enable_clipboard gating, route client outbound WireMessage::Channel over QUIC bi-streams, add connect_with_channel_manager, and isolate/bound perigee-client tests (BUG-0066, BUG-0069, FEAT-0006)
- Step ID: `STEP 13E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-client/src/session.rs`
  - `crates/perigee-client/src/bridge.rs`
  - `crates/perigee-client/src/connect.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
