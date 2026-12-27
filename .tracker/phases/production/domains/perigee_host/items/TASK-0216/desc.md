## Problem Description
Imported from roadmap step `STEP 17B`: Replace WindowsDxgiCapturer stand-in with real DXGI Desktop Duplication (IDXGIOutput1::DuplicateOutput, D3D11 staging copy, multi-adapter/multi-output enumeration, DXGI_ERROR_ACCESS_LOST recovery, connect_live, pure-Rust pitch-copy & monitor-list helpers) (FEAT-0010; Carbon escalation candidate)
- Step ID: `STEP 17B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/backends/windows.rs`
  - `crates/perigee-host/src/backends/mod.rs`
  - `crates/perigee-host/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
