## Problem Description
Imported from roadmap step `STEP 19AB`: Implement cross-platform Windows WTS Session-0 broker state machine (WindowsWorkerCapturer, WindowsWorkerInputInjector, WindowsWorkerCommand), Win32WtsSpawner, and sync_thread_to_input_desktop in windows_worker.rs and update .rocket/components/perigee_host.toml (BUG-0076, FEAT-0010)
- Step ID: `STEP 19AB`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/backends/windows_worker.rs`
  - `crates/perigee-host/src/backends/mod.rs`
  - `.rocket/components/perigee_host.toml`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
