## Problem Description
Imported from roadmap step `STEP 21BB`: Add PRQ1/PRR1 worker pipe resize request/result framing (worker_pipe.rs, mod.rs), ignore unsolicited ResizeResult in Linux worker.rs, and implement FrameCapturer::apply_resize_request on WindowsWorkerCapturer (windows_worker.rs) with cross-platform tests (BUG-0144, FEAT-0008, FEAT-0010)
- Step ID: `STEP 21BB`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/backends/{worker_pipe.rs`
  - `mod.rs`
  - `worker.rs`
  - `windows_worker.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
