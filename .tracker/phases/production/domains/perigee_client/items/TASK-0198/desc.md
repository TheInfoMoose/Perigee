## Problem Description
Imported from roadmap step `STEP 14E`: Implement ReconnectPolicy and connect_with_reconnect (SessionState::Reconnecting bounded exponential backoff with cancellation) in perigee-client (FEAT-0005)
- Step ID: `STEP 14E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-client/src/connect.rs`
  - `crates/perigee-client/src/session.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
