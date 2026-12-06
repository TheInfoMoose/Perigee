## Problem Description
Phase 13b review Finding 3 (crates/perigee-client/src/session.rs:405-413, crates/perigee-host/src/daemon.rs:530-533): ClientSessionPipeline::demux_loop awaits seed_local_clipboard() inline on AuthResponse before SessionState::Active, and HostSessionEngine::run_capture_loop_with_video awaits it before spawning capture and QUIC tasks. If the OS clipboard owner is hung at connect time, session startup stalls. Move seeding into the clipboard monitor startup task or bound it with a short timeout.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
