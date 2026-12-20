## Problem Description
Requirement `R5` and `R11` mandate verified bidirectional file transfer built on `simply-transfer-link`. Currently `perigee-net/src/pairing.rs` uses `simply-transfer-link` solely with `pairing_only: true`; `SharePolicy`, `LinkServer`, `DataPlane`, and `LinkClient` transfer APIs have zero callers in Perigee, `AddDesktopModalTab::SharedFolders` (`crates/perigee-ui/src/modal.rs:274-280`) is static placeholder text, and `vendor/ST_Rust_Age/simply-transfer-link` only implements client-to-server `BeginUpload` (`protocol.rs:11-50`) with no server-to-client download operation.

Deliverables (`R5`, `R11`):
1. Add server-to-client verified download (`BeginDownload` / `DownloadGrant` / `LinkClient::download` with streaming SHA-256 verification and `Pause`/`Cancel` controls) to `simply-transfer-link` (upstream `ST_Rust_Age` + vendor sync).
2. Wire `SharePolicy`, `LinkServer`, and `DataPlane` into `perigee-host` / `perigee-client` bound strictly to the configured VPN interface.
3. Expose `perigee ls`, `perigee push`, and `perigee pull` subcommands in `perigee-cli` and Shared Folders configuration + file transfer browser/progress UI in `perigee-ui`.

## Reproduction Steps
1. Inspect `vendor/ST_Rust_Age/simply-transfer-link`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `vendor/ST_Rust_Age/simply-transfer-link`
