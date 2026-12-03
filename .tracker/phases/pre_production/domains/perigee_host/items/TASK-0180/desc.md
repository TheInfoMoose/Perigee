## Problem Description
Imported from roadmap step `STEP 12E`: Disable stand-in fake Opus audio stream spam in HostSessionEngine::run_capture_loop_with_video and assert full-frame loopback video with zero unsolicited audio (BUG-0077, BUG-0072)
- Step ID: `STEP 12E`
- Command: `/goal`
- Roadmap order: 5
- Target files:
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
