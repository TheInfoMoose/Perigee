## Problem Description
In crates/perigee-host/src/host.rs:990-993,1090-1117, Windows HostTool::CaptureWorker resets consecutive_connect_failures=0 on connect_live Ok before any frame is captured and passes hardcoded 0 to decide_windows_worker_recovery on capture_next_frame Err. If connect_live succeeds repeatedly while capture_next_frame fails (e.g. DPMS-asleep initial-frame timeout or persistent fatal AcquireNextFrame HRESULT) in the same session, the worker loops forever and keeps WindowsWorkerCapturer blocked in read_worker_message. Fix: reset consecutive_connect_failures=0 only after a frame is captured and apply the retry cap to pre-first-frame capture_next_frame errors.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
