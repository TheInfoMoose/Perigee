## Problem Description
Phase 13 review F6 (crates/perigee-host/src/daemon.rs:336-339): Under MediaMode::FollowSeat (perigee-host.service), the daemon has no DISPLAY/WAYLAND_DISPLAY so SystemClipboardBackend degrades to None. Proxy host clipboard operations through the per-seat capture-worker/capture-broker via a ClipboardBackend implementation.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
