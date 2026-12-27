## Problem Description
Imported from roadmap step `STEP 17C`: Complete WindowsSendInputInjector with virtual-desktop 0..=65535 multi-monitor pointer normalization (set_output_layout, GetSystemMetrics fallback, normalized 0.0..=1.0 + pixel coords) and full Linux evdev→Win32 Set-1 + EXTENDEDKEY keyboard translation (FEAT-0010)
- Step ID: `STEP 17C`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/backends/windows.rs`
  - `crates/perigee-host/src/backends/mod.rs`
  - `crates/perigee-host/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
