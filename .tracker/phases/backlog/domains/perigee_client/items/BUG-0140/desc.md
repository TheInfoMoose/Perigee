## Problem Description
Phase 20b review Card 1: crates/perigee-client/src/window.rs:934-942 resets streamed_monitor_id = None on Reconnecting -> Connected without resetting active_monitor_id = 0, leaving a stale monitor_id when topology_rx is None.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
