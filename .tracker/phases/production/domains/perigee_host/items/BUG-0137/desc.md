## Problem Description
Phase 20 review Card 4: windows.rs:1355-1359 stamps requested scale_factor onto refreshed_monitors although ChangeDisplaySettingsExW does not change OS DPI; next frame reinitialize_live_session() reverts scale_factor to OS DPI, emitting a spurious second DisplayLayout.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
