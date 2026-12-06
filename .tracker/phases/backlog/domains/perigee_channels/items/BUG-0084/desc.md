## Problem Description
Phase 13b review Finding 1 (crates/perigee-channels/src/clipboard.rs:449-455, 516-523): ClipboardChannelHandler::last_content() and handle_remote_clipboard(ClipboardPayload::Files) call self.state.lock() directly on Tokio async worker threads while spawn_blocking OS clipboard I/O may hold the same std::sync::Mutex. Wrap both in spawn_blocking or separate last_content snapshot locking from the backend mutex.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
