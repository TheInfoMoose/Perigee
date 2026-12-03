## Problem Description
Requirement `R4` mandates bidirectional universal clipboard synchronization (`text`, `images`, `files`) with zero echo loops. Today `ClipboardChannelHandler::start_clipboard_monitor` (`crates/perigee-channels/src/clipboard.rs:56-125`) has zero callers across the workspace, `perigee-client` (`session.rs:416-425`, `bridge.rs:208-308`) drops incoming channel messages and never accepts bidirectional QUIC streams, and `ClipboardPayload::Files` is a no-op.

Deliverables (`R4`):
1. Wire bidirectional QUIC virtual channel streams and cancellable clipboard monitoring into `perigee-host`, `perigee-client`, `perigee connect --window`, and `perigee-ui` (respecting `SessionConfig::enable_clipboard`).
2. Replace timing-racy `100 ms` suppression with deterministic content-digest echo suppression, validate image dimensions/byte bounds, and add native Wayland clipboard support (`ext-data-control-v1` / `zwlr-data-control-v1` in the active user session worker on Linux, since `arboard` without Wayland data-control fails in headless/service contexts).
3. Support file-list clipboard copy/paste coordinated with `simply-transfer-link` transfers.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
