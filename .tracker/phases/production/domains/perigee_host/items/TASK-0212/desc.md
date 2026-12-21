## Problem Description
Imported from roadmap step `STEP 16D`: Make Linux compressed AV1 the mandatory default for live and follow-seat sessions, retire RawVideoEncoder from live/follow-seat host, worker, and broker paths while keeping MediaMode::StandIn cross-platform raw fixture, and update CLI codec help (BUG-0071, TASK-0103)
- Step ID: `STEP 16D`
- Command: `/boost`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/{lib.rs`
  - `host.rs`
  - `daemon.rs}`
  - `crates/perigee-host/src/backends/{worker.rs`
  - `broker.rs}`
  - `crates/perigee-cli/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
