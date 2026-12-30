## Problem Description
Imported from roadmap step `STEP 20B`: Implement path-injectable Linux vkms configfs virtual display provisioning/teardown (headless.rs), FrameCapturer::apply_resize_request + ResizeOutcome + diff_monitor_layouts (backends/mod.rs), and Windows EnumDisplaySettingsW/ChangeDisplaySettingsExW dynamic mode switching (backends/windows.rs) (FEAT-0008)
- Step ID: `STEP 20B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/headless.rs`
  - `crates/perigee-host/src/backends/{mod.rs`
  - `windows.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
