# simply-transfer-link

## Integration
- Provides Ed25519-pinned SSH `st-control/1` pairing (`Request::Pair`), `SharePolicy` path confinement, directory listing/stat/SHA-256 hashing, and ticketed QUIC `DataPlane` uploads (`BeginUpload`).

## Current Gaps & Tracked Work
- **`FEAT-0007` (High):** Perigee only uses `pairing_only: true` (`perigee-net/src/pairing.rs`). Zero file transfer (`SharePolicy`, `LinkServer`, `DataPlane`, CLI `push`/`pull`/`ls`, UI Shared Folders) is wired, and `simply-transfer-link` itself lacks server-to-client `BeginDownload` / `DownloadGrant`.
- **`BUG-0064` (Critical):** `russh 0.64.1` pulls `russh-util -> chrono 0.4.45` (`RUSTSEC-2026-0543`) and carries `RUSTSEC-2026-0495` until upgraded to `russh >= 0.65.0`.
