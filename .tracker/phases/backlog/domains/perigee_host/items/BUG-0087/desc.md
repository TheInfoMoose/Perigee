## Problem Description
Phase 13b review Finding 4 (crates/perigee-host/src/daemon.rs:1223-1231, 1273-1281): Host Tasks 2 (datagrams) and 3 (uni-streams) await channel_manager.route_channel_message(vc).await inline, so a peer sending WireMessage::Channel on a datagram or uni-stream while the host OS clipboard blocks can stall InputEvent/FrameAck or control/Disconnect handling. Route host inbound WireMessage::Channel through a bounded worker queue (mirroring perigee-client/src/session.rs) or reject Channel frames on datagrams/uni-streams.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
