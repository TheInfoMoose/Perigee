## Problem Description
Phase 19a F3 (new defect, plan): crates/perigee-host/src/host.rs:978-1055 retries WindowsDxgiCapturer::connect_live(*output) indefinitely without exiting when its WTS session loses the active console (Fast User Switching or detach), while parent WindowsWorkerCapturer::capture_next_frame() (windows_worker.rs:500-532) blocks indefinitely on read_worker_message and never re-polls WTSGetActiveConsoleSessionId(). Check ProcessIdToSessionId vs WTSGetActiveConsoleSessionId on capture/connect errors (exit immediately on session mismatch and after a bounded consecutive connect_live retry cap), and add a worker-exit recovery regression test.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
