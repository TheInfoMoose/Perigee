## Problem Description
`QuicTransportConfig::default()` (`crates/perigee-net/src/lib.rs:38-48`) sets `keep_alive_interval_ms: 2_000` (`endpoint.rs:104-106, 237-238`), which sends QUIC PING frames every 2 seconds so open connections never reach `max_idle_timeout_ms` (`10_000`).

Meanwhile, RFC 9221 QUIC datagrams (`send_datagram` / `recv_datagram`) are unreliable UDP frames that are never retransmitted if dropped on `lo0` under parallel test load or sent before server-side TLS 1.3 Client `Finished` processing completes. Four tests send a single datagram and `.await` `recv_datagram()` and `JoinHandle` with **zero `tokio::time::timeout`**:
- `crates/perigee-net/src/manager.rs:188-234` (`test_quic_loopback_handshake_and_datagram`)
- `crates/perigee-net/src/manager.rs:313-382` (`test_quic_loopback_combined_datagram_and_uni_stream_with_metrics_monitor`)
- `crates/perigee-net/tests/quic_tests.rs:234-345` (`test_loopback_datagram_and_length_prefixed_uni_stream_transmission`)
- `crates/perigee-client/src/bridge.rs:340-520` (`test_quic_session_bridge_end_to_end_loopback`)
(Plus `crates/perigee-ui/src/session_controller.rs:978, 1000, 1038` and `crates/perigee-client/src/session.rs:537-929`.)

On `macos-latest`, a single dropped loopback UDP packet stalls `cargo test --workspace` until GitHub Actions cancels the job at the 6-hour (`360m`) limit (observed in runs `40866572288`, `40985847535`, `41440810081`, `42617139654`). Wrap all async test waits in bounded `tokio::time::timeout` and synchronize connection readiness / retry unreliable datagram probes in loopback tests.

## Reproduction Steps
1. Inspect `crates/perigee-net`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-net`
