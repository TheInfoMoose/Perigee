## Problem Description
Phase 20 review Card 3: daemon.rs:918-942 publishes post_capture_monitors TopologyMessage diffs to the client on MediaMode::Live without invoking layout_sink to refresh UinputInjector/WindowsSendInputInjector multi-monitor bounds.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
