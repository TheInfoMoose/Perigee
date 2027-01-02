## Problem Description
WindowsWorkerCapturer (crates/perigee-host/src/backends/windows_worker.rs), used by the MSI default LocalSystem --media follow-seat service, does not override FrameCapturer::apply_resize_request (inheriting ResizeOutcome::Unsupported). Verified live in Windows 11 VM: TopologyMessage::ResizeRequest / --scaling native silently does nothing against the installed service, working only under interactive --media live. Fix: forward ResizeRequest over worker_pipe.rs / WindowsWorkerCommand to Session-1 capture-worker (host.rs) to invoke WindowsDxgiCapturer::apply_resize_request and return refreshed DisplayLayout.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
