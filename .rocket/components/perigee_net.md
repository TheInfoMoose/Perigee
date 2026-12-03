# perigee-net

## Data
- Enforces fail-closed VPN interface / IP binding (`VpnSocketFactory`), mutual TLS 1.3 with Ed25519 `NodeIdentity` (`identity.key`) and `TrustedKeys` (`known_hosts` / `trusted_clients`), QUIC datagrams + streams, and one-time SSH pairing (`FEAT-0001`, complete).

## Current Gaps & Tracked Work
- **`BUG-0066` (High):** `QuicTransportConfig::default()` enables 2s keep-alive PINGs while four loopback tests `.await` single unreliable RFC 9221 UDP datagrams without `tokio::time::timeout`, causing 6-hour CI hangs on `macos-latest` when `lo0` drops a UDP packet.
