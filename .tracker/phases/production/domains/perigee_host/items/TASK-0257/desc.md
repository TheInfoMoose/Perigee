## Problem Description
Imported from roadmap step `STEP 20C`: Stream TopologyMessage::{DisplayLayout,DisplayAdded,DisplayRemoved}, handle non-blocking TopologyMessage::ResizeRequest + StandInCapturer resize in HostSessionEngine (daemon.rs), and add perigee-host virtual-display create|remove (host.rs, lib.rs) (FEAT-0008)
- Step ID: `STEP 20C`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/{daemon.rs`
  - `host.rs`
  - `lib.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
