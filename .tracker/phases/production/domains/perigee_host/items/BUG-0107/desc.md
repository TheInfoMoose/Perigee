## Problem Description
crates/perigee-host/src/backends/windows.rs:2275-2322 calls GetSystemMetrics(SM_*VIRTUALSCREEN) on Windows whenever output_layout.virtual_desktop is None, ignoring self.live_injection_enabled == false. In test_win32_multimonitor_normalized_and_negative_origin_pointer_mapping (windows.rs:3426-3437), WindowsSendInputInjector::new(1280, 720) + set_screen_size(1920, 1080) asserts virtual_desktop_bounds() == 1920x1080, which fails on windows-latest (1024x768) and any Windows host not at 0,0 1920x1080. Fix: gate the GetSystemMetrics fallback on self.live_injection_enabled.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
