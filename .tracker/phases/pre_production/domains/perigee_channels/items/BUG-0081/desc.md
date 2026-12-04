## Problem Description
Phase 13 review F4 (crates/perigee-channels/src/clipboard.rs:317,352, crates/perigee-host/src/daemon.rs:520-523, crates/perigee-client/src/session.rs:238-274,504-518): Both monitors start with last_content=Empty and fire immediately at t=0, swapping pre-existing client/host clipboards in flight; host bi-stream can also race AuthResponse in demux_loop before Active. Seed last_content from local clipboard on monitor start (syncing only post-connect changes) and gate WireMessage::Channel routing in demux_loop on SessionState::Active.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
