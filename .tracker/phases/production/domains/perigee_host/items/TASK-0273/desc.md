## Problem Description
Imported from roadmap step `STEP 21BC`: Add cross-platform WorkerResizeQueue + handle_worker_resize_request helpers and wire Windows HostTool::CaptureWorker to execute WindowsDxgiCapturer::apply_resize_request, update injector layout, and reply over stdout (BUG-0144, FEAT-0008, FEAT-0010)
- Step ID: `STEP 21BC`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/host.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
