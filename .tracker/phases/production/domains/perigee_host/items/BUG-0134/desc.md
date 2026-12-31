## Problem Description
Phase 20 review Card 1: window.rs select_active_monitor_id picks is_primary instead of streamed frame.monitor_id; daemon.rs:822-833 sets layout_sink active_id = req.monitor_id overwriting the captured output's active_monitor_id; windows.rs:1396 unconditionally overwrites self.scale_factor even when target_monitor_id != self.display_id.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
