## Problem Description
Imported from roadmap step `STEP 20BC`: Guard Windows DXGI live resize against mutating uncaptured monitors (BUG-0134) and preserve authoritative enumerated scale_factor (BUG-0137, FEAT-0008)
- Step ID: `STEP 20BC`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/backends/{windows.rs`
  - `mod.rs}`
  - `crates/perigee-host/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
