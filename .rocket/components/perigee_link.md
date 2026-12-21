# perigee-link

## Integration
- Perigee-owned crate providing Ed25519-pinned SSH `perigee-control/1` pairing (`Request::Pair`), `SharePolicy` path confinement, directory listing/stat/SHA-256 hashing, and ticketed QUIC `perigee-link` `DataPlane` transfers (`BeginUpload`).

## Current Gaps & Tracked Work
- **`FEAT-0007` (High):** Perigee currently uses `pairing_only: true` (`perigee-net/src/pairing.rs`). Full file transfer (`SharePolicy`, `LinkServer`, `DataPlane`, CLI `push`/`pull`/`ls`, and server-to-client `BeginDownload` / `DownloadGrant`) remains to be wired.
- **`BUG-0064` (Critical):** `russh 0.64.1` pulls `russh-util -> chrono 0.4.45` (`RUSTSEC-2026-0543`) and carries `RUSTSEC-2026-0495` until upgraded to `russh >= 0.65.0`.
