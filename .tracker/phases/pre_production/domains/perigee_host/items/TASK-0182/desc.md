## Problem Description
Imported from roadmap step `STEP 13A`: Declare "Win32_Graphics_Direct3D" in [workspace.dependencies].windows.features so standalone perigee-host compiles on Windows (BUG-0068)
- Step ID: `STEP 13A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `Cargo.toml`
  - `crates/perigee-host/src/backends/windows.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
