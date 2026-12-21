## Problem Description
Phase 14 review Card #9 (crates/perigee-client/src/connect.rs:254-260, 767-810). connect_with_channel_manager only applies options.handshake_timeout after QUIC connects, so transport.connect_mtls waits ~10s per attempt on unreachable UDP ports (causing test_connect_with_reconnect_respects_max_attempts_and_cancel to take ~20s and --timeout to not bound silent/firewalled host dials). Fix: share options.handshake_timeout deadline across transport.connect_mtls and the post-QUIC handshake.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
