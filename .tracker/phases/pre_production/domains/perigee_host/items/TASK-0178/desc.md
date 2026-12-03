## Problem Description
Imported from roadmap step `STEP 12C`: Plumb HostCodec through WorkerCapturer, CaptureBroker (SPAWN <output> <mode> [raw|av1]), and HostSessionEngine::build_follow_seat_media (BUG-0071, TASK-0103)
- Step ID: `STEP 12C`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-host/src/backends/broker.rs`
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
