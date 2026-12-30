## Problem Description
Imported from roadmap step `STEP 19AD`: Bound remaining unbounded async waits in daemon.rs tests and migrate perigee-host / perigee-cli test call sites off dead wire variants VideoCodec::H265 and ControlMessage::KeepAlive (TASK-0175)
- Step ID: `STEP 19AD`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-host/src/encoder_mf.rs`
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
