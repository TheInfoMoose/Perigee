## Problem Description
Imported from roadmap step `STEP 18CA`: Fix macOS Clippy unused_assignments compile error in HostSessionEngine::with_session_options via mutually exclusive build_standin_compressed_encoder #[cfg] dispatch (BUG-0124, advances BUG-0119)
- Step ID: `STEP 18CA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
