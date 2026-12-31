## Problem Description
Phase 20 review Card 5: daemon.rs:4065-4076 checks encoded_bytes.len() < MAX_WIRE_FRAME_BYTES on a single video_rx.recv() (stale queued 320x180 frame) without draining until a post-resize clamped frame arrives.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
