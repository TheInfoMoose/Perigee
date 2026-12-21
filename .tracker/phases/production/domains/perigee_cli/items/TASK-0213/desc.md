## Problem Description
Imported from roadmap step `STEP 16E`: Harden perigee-client wgpu + winit viewport (window.rs: zero-size/minimized guard, ScaleFactorChanged, live-size Lost/Outdated recovery, Focused(false) modifier reset, ViewerTelemetry, ViewerConnectionState title feedback, headless state tests) and wire reconnect status in perigee-cli + multi-attempt retry loopback test (BUG-0070, TASK-0201, advances FEAT-0005)
- Step ID: `STEP 16E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-client/src/{window.rs`
  - `lib.rs}`
  - `crates/perigee-cli/src/main.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
