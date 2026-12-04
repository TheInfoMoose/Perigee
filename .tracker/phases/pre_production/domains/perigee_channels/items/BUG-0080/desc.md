## Problem Description
Phase 13 review F3 (crates/perigee-channels/src/clipboard.rs:364-367,408-434,449-500, crates/perigee-client/src/session.rs:504-518): arboard get_image/set_image performs synchronous PNG encode/decode (up to 12 MiB RGBA8) and X11/Wayland IPC directly on Tokio worker threads, and demux_loop awaits route_channel_message inline, stalling video decode and FrameAck. Offload ClipboardBackend operations to spawn_blocking or a dedicated blocking thread and dispatch inbound clipboard routing asynchronously off demux_loop.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
