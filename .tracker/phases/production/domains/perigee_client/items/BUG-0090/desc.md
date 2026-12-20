## Problem Description
Phase 14 review Finding #3 (crates/perigee-client/src/connect.rs:262-309, 410-421; bridge.rs:10-39). Racing connect_with_channel_manager in tokio::select! against wait_for_cancel drops the future without calling bridge.disconnect() if cancelled after QuicSessionBridge::spawn_with_channel_manager has spawned tasks (QuicSessionBridge has no Drop impl), leaking the live QUIC connection and pump/clipboard tasks. Fix: thread cancel_rx into an internal cancellable connect helper so mid-handshake cancellation awaits bridge.disconnect("reconnect cancelled").

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
