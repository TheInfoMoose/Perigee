## Problem Description
In crates/perigee-host/src/backends/windows_worker.rs:611-616 (capture_next_frame) and 757-762 (apply_resize_request stale-reply drain), WorkerMessage::ResizeResult payloads are discarded without updating self.monitors or layout_sink. If a worker's ResizeOutcome::Applied(monitors) arrives after the 128-message drain budget expires or as a superseded reply, WindowsWorkerCapturer::enumerate_monitors() (polled by daemon.rs to diff DisplayLayout) stays stale until worker reconnect or another resize. Fix: call self.update_monitors_and_notify(monitors) when ResizeResult carries ResizeOutcome::Applied(monitors).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
