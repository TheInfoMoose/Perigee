## Problem Description
Phase 19a F5 (test defect, plan): crates/perigee-host/src/backends/windows_worker.rs:481-483 unconditionally returns true even before a worker spawns or during HoldIdle (diverging from Linux WorkerCapturer::is_live_display(), which checks self.current.is_some()). Return self.state.lock()...current.is_some() and update unit tests at windows_worker.rs:1126-1345.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
