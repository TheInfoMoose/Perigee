## Problem Description
Imported from roadmap step `STEP 13D`: Use in-memory clipboard under MediaMode::StandIn, add PerigeeHostDaemon::set_channel_manager_factory, start cancellable clipboard monitor in HostSessionEngine::run_capture_loop_with_video, and route outbound WireMessage::Channel over QUIC bi-streams (BUG-0069, FEAT-0006)
- Step ID: `STEP 13D`
- Command: `/boost`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-host/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
