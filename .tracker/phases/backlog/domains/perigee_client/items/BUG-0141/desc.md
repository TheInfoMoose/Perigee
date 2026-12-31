## Problem Description
Phase 20b review Card 2: crates/perigee-client/src/window.rs:1660-1665 calls flush_pending_resize_at before drain_latest_frame, causing a transient primary-monitor resize and 1-tick delay when a non-primary frame is already queued on the same tick.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
