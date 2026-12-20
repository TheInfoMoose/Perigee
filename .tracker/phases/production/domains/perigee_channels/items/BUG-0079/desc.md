## Problem Description
Phase 13 review F2 (Cargo.toml:120, Cargo.lock, crates/perigee-channels/src/clipboard.rs:94-106): arboard 3.7.0 is compiled with default X11-only Linux features (x11rb, no wl-clipboard-rs). On pure Wayland desktops without DISPLAY/XWayland, SystemClipboardBackend silently degrades to None. Enable features = ["wayland-data-control"] on arboard in Cargo.toml and update Cargo.lock.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
