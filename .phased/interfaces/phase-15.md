# Phase 15 Authoritative Interface Reference

**Phase goal:** Migrate `ST_Rust_Age` crates into Perigee ownership (`crates/perigee-link`, `crates/perigee-snapshots`), delete `vendor/` (`vendor/ST_Rust_Age/`, `vendor/libcosmic/`) and `crates/perigee-ui`, realign packaging/CI/skills/`.rocket/` to the non-COSMIC workspace architecture, fix Phase 14 shared `perigee-common`/`perigee-client` defects (`BUG-0090`, `BUG-0091`, `BUG-0093`, `BUG-0095`), and execute the full agent-side dependency/lockfile update (`BUG-0064`, `BUG-0079`, RustSec CVEs & yanked crates, `ratatui` + `crossterm` TUI prep).

**Scope:** `Cargo.toml`, `Cargo.lock`, `.cargo/audit.toml`, `deny.toml`, `crates/perigee-snapshots`, `crates/perigee-link`, `crates/perigee-net`, `crates/perigee-channels`, `crates/perigee-common`, `crates/perigee-client`, `crates/perigee-ui` (delete), `vendor/` (delete), `.github/workflows/release.yml`, `packaging/{linux,macos,windows}/*`, `.agents/skills/*`, `.rocket/*`.

---

## §1 Crate Ownership & Workspace Layout (`STEP 15A`, `STEP 15B`)

### §1.1 Owned Link & Snapshot Crates (`STEP 15A`)
- **Moved crates (workspace members, zero `vendor/ST_Rust_Age/`):**
  - `crates/perigee-snapshots` (migrated from `vendor/ST_Rust_Age/simply-transfer-snapshots`):
    - `[package]` name = `"perigee-snapshots"`, inheriting `version`, `edition`, `authors`, `license`, `rust-version`, `repository` from `[workspace.package]`.
    - Dependencies: `thiserror.workspace = true`, `tracing.workspace = true`.
    - Preserves public API verbatim: `SnapshotError`, `VolumeInfo`, `Snapshot`, `SnapshotDriver`, `FallbackSnapshotDriver`, `list_local_volumes`, `resolve_owning_volume`, `group_paths_by_volume`, `get_native_driver`, `linux::LinuxSnapshotDriver`, `macos::ApfsSnapshotDriver`, `windows::VssSnapshotDriver`.
  - `crates/perigee-link` (migrated from `vendor/ST_Rust_Age/simply-transfer-link`):
    - `[package]` name = `"perigee-link"`, inheriting `version`, `edition`, `authors`, `license`, `rust-version`, `repository` from `[workspace.package]`.
    - Dependencies: `perigee-snapshots.workspace = true`, `quinn = { workspace = true, features = ["bloom"] }` (preserves existing `fastbloom` lockfile edge so `STEP 15A` stays 100% offline), `rand`, `rcgen`, `russh`, `rustls`, `serde`, `serde_json`, `sha2`, `thiserror`, `tokio`, `[target.'cfg(unix)'.dependencies] libc.workspace = true`, `[dev-dependencies] tempfile.workspace = true`.
    - Preserves public API verbatim: `LinkError`, `client::{HostPin, UploadAck, Control, LinkClient, pin_matches}`, `paths::{ShareRoot, SharePolicy, Access, open_for_write}`, `protocol::{MAX_FRAME, Request, Response, ShareRootInfo, EntryInfo, VolumeEntry, UploadGrant, write_frame, read_frame}`, `server::{LinkServer, RequestContext, handle_request}`, `trust::{TrustStore, MemoryTrustStore, FileTrustStore, parse_public_key}`.
    - Protocol wire identifiers updated to Perigee ownership inside `crates/perigee-link/src/{client,data,server}.rs`: SSH subsystem `"perigee-control/1"` (was `"st-control/1"`) and QUIC data ALPN `b"perigee-link"` (was `b"simply-transfer"`).
- **Deleted:** entire `vendor/ST_Rust_Age/` directory (including unused `simply-transfer-crypto/`).
- **Workspace root (`Cargo.toml`) after `STEP 15A`:**
  - `members` adds `"crates/perigee-snapshots"` and `"crates/perigee-link"`.
  - `exclude` removes `"vendor/ST_Rust_Age"`.
  - `[workspace.dependencies]` replaces `simply-transfer-snapshots` and `simply-transfer-link` with:
    - `perigee-snapshots = { path = "crates/perigee-snapshots", version = "0.1.0" }`
    - `perigee-link = { path = "crates/perigee-link", version = "0.1.0" }`
- **Downstream wiring:**
  - `crates/perigee-net/Cargo.toml` replaces `simply-transfer-link` with `perigee-link = { workspace = true }`.
  - `crates/perigee-net/src/pairing.rs` replaces `simply_transfer_link::*` imports and docstrings with `perigee_link::*` (preserving all public `perigee_net::pairing` signatures and tests).
  - `crates/perigee-net/src/lib.rs`, `crates/perigee-channels/src/lib.rs`, `.agents/skills/perigee-wire-and-quic/SKILL.md`, `.agents/skills/perigee-st-channels/SKILL.md`, `.gitignore` (drop `.simply-transfer/`), and `deny.toml` (`allow-git` drops `ST_Rust_Age`) updated to reference `perigee-link` / `perigee-snapshots` with zero `ST_Rust_Age` ties.

### §1.2 `perigee-ui` & `vendor/libcosmic` Retirement (`STEP 15B`)
- **Deleted:** entire `crates/perigee-ui/`, entire `vendor/libcosmic/`, and `.agents/skills/perigee-cosmic-iced-ui/`.
- **Workspace root (`Cargo.toml`) after `STEP 15B`:**
  - `members` contains the 9 workspace crates: `perigee-common`, `perigee-protocol`, `perigee-snapshots`, `perigee-link`, `perigee-net`, `perigee-channels`, `perigee-client`, `perigee-host`, `perigee-cli`.
  - `exclude` array is removed (no `vendor/` directory remains).
  - `[patch."https://github.com/pop-os/libcosmic"]` section is removed.
  - `[workspace.dependencies]` removes UI-only entries: `perigee-ui`, `libcosmic`, `cosmic-config`, `glow`, `raw-window-handle`, `bytemuck`, `tiny-skia`, `taffy`, `image`, `png`, `rfd`, `notify`, `notify-rust`.
  - `[workspace.dependencies]` **strictly preserves** `wgpu` and `winit` (used by `crates/perigee-client`).
- **`deny.toml`:** removes `"https://github.com/pop-os/libcosmic"` from `[sources].allow-git` (leaving `allow-git = []`).
- **`.agents/skills/perigee-quality-gate/SKILL.md`:** updates crate count wording to `"9-crate workspace"`.

---

## §2 Packaging & Release Workflow Entrypoints (`STEP 15C`)

All release checks and OS packaging scripts replace retired `perigee-ui` with `perigee` (CLI/client entrypoint, with Phase 18 TUI planned inside `perigee`) alongside `perigee-host`:

1. **`.github/workflows/release.yml`:**
   - Release binary smoke validation runs `perigee-host(.exe)` (with `PERIGEE_SMOKE_TEST=1 PERIGEE_BIND_ADDR=127.0.0.1:0`) and `perigee(.exe) --help` (instead of `perigee-ui(.exe)`).
   - AppImage smoke validation remains 0-arg AppImage (now invoking `perigee` via `AppRun`, printing help and exiting `0`) and `--server` (invoking `perigee-host`).
2. **Linux (`packaging/linux/`):**
   - `AppRun`: default fallback executes `"${APPDIR}/usr/bin/perigee" "$@"` (preserving `INVOKED_NAME` and `--server`/`--daemon`/`--cli` dispatch).
   - `com.theinfomoose.Perigee.desktop`: `Exec=perigee`, `Terminal=true`, `Comment` updated to drop COSMIC-specific wording while keeping `Perigee` desktop metadata valid.
   - `com.theinfomoose.Perigee.metainfo.xml`: `<provides>` lists `<binary>perigee</binary>` and `<binary>perigee-host</binary>` (removing `<binary>perigee-ui</binary>`), `<summary>` updated to drop COSMIC-specific GUI wording.
   - `package-linux.sh`: discovers `BIN_DIR` via `perigee` + `perigee-host` (not `perigee-ui`), removes all `perigee-ui` installs/copies and RPM `%files` entries across `.tar.gz`, `.deb`, `.rpm`, and `.AppImage`, while continuing to ship `perigee`, `perigee-host`, systemd units (`perigee-host.service`, `perigee-capture-broker.{service,socket}`), sysusers, udev, and `Requires: acl`.
3. **macOS (`packaging/macos/`):**
   - `Info.plist`: `CFBundleExecutable` set to `perigee` (preserving TCC usage descriptions and bundle metadata).
   - `package-macos.sh`: discovers `BIN_DIR` via `perigee` + `perigee-host`, removes `perigee-ui` installs from tarball and `Perigee.app/Contents/MacOS/`.
4. **Windows (`packaging/windows/`):**
   - `package-windows.ps1`: discovers `$BinDir` via `perigee.exe` + `perigee-host.exe`, removes `perigee-ui.exe` copy from `.zip` staging.
   - `perigee.wxs`: removes `ViewerExecutable` (`PerigeeUiExe`) component; moves `ApplicationStartMenuShortcut` and `CleanUpShortCut` onto `CliExecutable` (`PerigeeCliExe`, `perigee.exe`); preserves `HostExecutable` (`NT AUTHORITY\LocalService`, `--config-dir "[CommonAppDataFolder]Perigee"`) and `HostConfigDir` (`LockPermissions` with separate `Domain="NT AUTHORITY"` / `User="LocalService"`).

---

## §3 Rocket Bench (`.rocket/`) Component & Sub-Component Hierarchy (`STEP 15D`)

- **`.rocket/project.toml`:**
  - `[grid]` remains `cols = 8`, `rows = 6`.
  - Description updated to remove "COSMIC-native GUI" (reflecting Wayland/Linux/Windows/macOS host, `wgpu` viewport, and cross-platform CLI/TUI).
- **Deleted manifests:** `.rocket/components/{perigee_ui,libcosmic,simply_transfer_link}.{toml,md}`.
- **Component inventory (13 components, unique `(col, row)` coordinates within `0..8 x 0..6`):**

| ID | Kind | `parent_id` | `relative_path` | `(col, row)` | Tracking requirement (`[[features]]` / `[[external_tasks]]`) |
| :--- | :--- | :--- | :--- | :---: | :--- |
| `perigee_core` | `concept` | *(none)* | `crates` | `(0, 0)` | `[[features]]` umbrella (`id = "core_workspace_libraries"`, `pushed = false`) |
| `perigee_common` | `storage` | `perigee_core` | `crates/perigee-common` | `(1, 0)` | Preserve `FEAT-0005` + existing `[[external_tasks]]` (add `src/store.rs` to `files`) |
| `perigee_protocol` | `data_stream` | `perigee_core` | `crates/perigee-protocol` | `(2, 0)` | Preserve `[[external_tasks]]` (`TASK-0175`, `STEPS-perigee_protocol`) |
| `perigee_snapshots` | `integration` | `perigee_core` | `crates/perigee-snapshots` | `(3, 0)` | `[[features]]` (`id = "volume_snapshot_drivers"`, `pushed = false`) |
| `perigee_link` | `integration` | `perigee_core` | `crates/perigee-link` | `(4, 0)` | Inherit `FEAT-0007` (`bidirectional_file_transfer`) from retired `simply_transfer_link` |
| `perigee_net` | `data_stream` | `perigee_core` | `crates/perigee-net` | `(5, 0)` | Preserve `FEAT-0001` + `[[external_tasks]]` (update text to `perigee-link`) |
| `perigee_channels` | `integration` | `perigee_core` | `crates/perigee-channels` | `(6, 0)` | Preserve `FEAT-0006` + `[[external_tasks]]` (`BUG-0079`) |
| `perigee_host` | `service_core` | *(none)* | `crates/perigee-host` | `(1, 2)` | Preserve all `[[features]]` and `[[external_tasks]]` |
| `perigee_client` | `logic` | *(none)* | `crates/perigee-client` | `(3, 2)` | Preserve all `[[external_tasks]]` |
| `perigee_cli` | `interface` | *(none)* | `crates/perigee-cli` | `(0, 3)` | Preserve all `[[external_tasks]]` |
| `perigee_tui` | `concept` | `perigee_cli` | `crates/perigee-tui` | `(1, 3)` | `flags = ["planned"]`; `[[features]]` (`id = "cross_platform_tui"`, `pushed = false`) |
| `packaging` | `custom` | *(none)* | `packaging` | `(4, 3)` | Preserve `FEAT-0011` + all `[[external_tasks]]` |
| `docs_and_scripts` | `concept` | *(none)* | `docs` | `(6, 3)` | Preserve all `[[external_tasks]]` |

- **Dual-Invariant Containment Edges (`[[connections]]` with `kind = "contains"` in `.rocket/project.toml`):**
  - `perigee_core` → `perigee_common`, `perigee_protocol`, `perigee_snapshots`, `perigee_link`, `perigee_net`, `perigee_channels` (6 edges).
  - `perigee_cli` → `perigee_tui` (1 edge).
- **Functional Edges (`[[connections]]` in `.rocket/project.toml`):**
  - Remove all edges referencing `perigee_ui`, `libcosmic`, or `simply_transfer_link`.
  - Add `perigee_link` → `perigee_snapshots` (`depends_on`), `perigee_net` → `perigee_link` (`depends_on`, `"SSH pair & transfer"`), `perigee_channels` → `perigee_link` (`data_flow`, `"file sync (FEAT-0007)"`), `perigee_tui` → `perigee_client` (`renders`, `"wgpu viewport"`), `perigee_tui` → `perigee_common` (`depends_on`, `"ProfileStore"`), `perigee_tui` → `perigee_net` (`depends_on`, `"trust & pairing"`).
  - Preserve existing edges for `perigee_host`, `perigee_client`, `perigee_cli`, `packaging` (without `packaging` → `perigee_ui`).
- **Audit Gate:** `rktb --path . audit --strict` exits `0` AND stdout contains zero `[ERROR]` and zero `[WARN] HierarchyDrift` lines.

---

## §4 Shared `perigee-common` & `perigee-client` Contracts (`STEP 15E`)

### §4.1 `ProfileStore` (`crates/perigee-common/src/store.rs`) — `BUG-0091`, `BUG-0093`
- **`ProfileStoreError`:**
  - Keep all existing variants (`Io`, `Parse { path: PathBuf, source: serde_json::Error }`, `Serialize`, `UnsupportedSchemaVersion`, `InvalidProfile`, `DuplicateProfile`, `NotFound`).
  - Add `ImportParse { source: serde_json::Error }` (`#[error("failed to parse imported profile JSON: {source}")]`) used exclusively for `import_json` JSON deserialization errors (never attributing payload syntax errors to `self.path`).
- **Normalization & uniqueness (`BUG-0091`):**
  - Trim `id`, `friendly_name`, and `host_address` on every profile persisted through `save()`, `upsert()`, and `import_json()` (rejecting empty trimmed `id`, `friendly_name`, or `host_address` with `ProfileStoreError::InvalidProfile`), and return the trimmed/normalized `ConnectionProfile` values from `upsert()` and `import_json()`.
  - Enforce BOTH unique trimmed `id` AND case-insensitive trimmed `friendly_name` uniqueness across all profiles in **both** `save()` and `upsert()`, returning `ProfileStoreError::DuplicateProfile(...)` on conflict. In `upsert()`, updating an existing profile with the same trimmed `id` may retain its own `friendly_name`.
  - Trim `favorite_ids` entries before filtering/deduplicating against the normalized profile IDs so an untrimmed input ID never loses its favorite flag.
- **Import favorites & error attribution (`BUG-0093`):**
  - `import_json(&self, json: &str)` returns `ProfileStoreError::ImportParse { source }` on malformed JSON (top-level parse failure, array parse failure, or catalog parse failure).
  - When importing a `ProfileCatalog` JSON payload, preserve `imported_catalog.favorite_ids`: map each trimmed favorite ID through the `(old_trimmed_id -> final_stored_id)` map (covering both unchanged IDs and freshly generated UUIDs on ID collision), ignore dangling IDs not present in the imported profiles, and append unique remapped IDs to `catalog.favorite_ids` in order without duplicating existing favorites.

### §4.2 `perigee-client` Connect Timeout & Mid-Handshake Cancel (`crates/perigee-client/src/connect.rs`) — `BUG-0090`, `BUG-0095`
- **Unified handshake deadline (`BUG-0095`):**
  - `connect_with_channel_manager` computes a single deadline `Instant::now() + options.handshake_timeout` before invoking `transport.connect_mtls(...)` and applies the remaining time budget across **both** `transport.connect_mtls(...)` and the post-QUIC session activation wait.
  - Non-timeout errors returned by `transport.connect_mtls(...)` preserve their exact inner error chain (e.g., `"mutual-TLS"` context remains intact for `test_connect_mtls_refuses_wrong_host_key`).
  - Timeout failures report an explicit timeout error; post-spawn bridge cleanup (`bridge.disconnect(...)`) executes with a short bounded timeout independent of the expired handshake deadline.
- **Cancellable mid-handshake teardown (`BUG-0090`):**
  - `connect_with_reconnect_using` passes `cancel_rx` into an internal cancellable connect helper (used by `connect_with_channel_manager` with a never-cancelling receiver, or sharing one internal helper) rather than racing an unowned `connect_with_channel_manager` future inside `tokio::select!`.
  - If cancellation triggers before `transport.connect_mtls(...)` finishes, abort the dial and return cancellation immediately.
  - If cancellation triggers **after** `QuicSessionBridge::spawn_with_channel_manager(...)` succeeds (during the `SessionState::Active` handshake wait), explicitly await `bridge.disconnect("reconnect cancelled")`, publish `SessionState::Terminated { reason: "reconnect cancelled" }` on `status_tx` (if present), and return the cancellation error immediately (never falling through to `attempt += 1` / `reconnect exhausted`), ensuring zero leaked QUIC connections or background tasks.

---

## §5 Dependency, Security Audit & Deny Contract (`STEP 15F`)

- **Root `Cargo.toml` updates:**
  - `arboard = { version = "3.7.0", features = ["wayland-data-control"] }` (or latest compatible `3.7.x` with `"wayland-data-control"` enabled; resolves `BUG-0079`).
  - `russh = { version = "0.65", default-features = false, features = ["flate2", "aws-lc-rs"] }` (latest published `>= 0.65.0`; resolves `RUSTSEC-2026-0495` and `BUG-0064`).
  - `serde` / `serde_json` workspace bounds bumped to latest unyanked, CVE-free `1.0.x` (`serde_json >= 1.0.157`, unyanked `serde >= 1.0.230` or latest non-yanked).
  - Add TUI workspace dependencies for Phase 18 (`crates/perigee-tui`): `ratatui` and `crossterm` (latest compatible alert-free crates.io versions, MIT-licensed).
  - Run `cargo update` so transitive crates resolve to patched, unyanked releases (`curve25519-dalek >= 5.1.0` [`RUSTSEC-2026-0620`], `p521 >= 0.14.1` [`RUSTSEC-2026-0662`], unyanked `ecdsa`, unyanked `pin-project-lite`, `serde_json >= 1.0.157` [`RUSTSEC-2026-0649`/`0650`/`0659`], unyanked `serde`/`serde_core`/`serde_derive`).
  - If `russh >= 0.65` introduces any minor API signature change in `crates/perigee-link/src/{client,server,trust}.rs` or `crates/perigee-net/src/pairing.rs`, adapt those call sites while preserving all public APIs and pairing tests.
- **`.cargo/audit.toml` & `deny.toml`:**
  - Remove `"RUSTSEC-2026-0495"` from BOTH `.cargo/audit.toml` and `deny.toml`.
  - Remove `"RUSTSEC-2026-0543"` from `.cargo/audit.toml` if `chrono` is absent from `Cargo.lock` after upgrading `russh` (retain a single documented `RUSTSEC-2026-0543` entry only if latest published `russh` still transitively depends on `chrono`, matching `deny.toml`'s `unmaintained = "workspace"`).
  - In `deny.toml`: change `db-path = "~/.cargo/advisory-dbs"` so `cargo-deny` does not collide with `cargo-audit`'s `~/.cargo/advisory-db` clone, and keep `allow-git = []`.
- **Verification invariant:** After `Cargo.lock` is updated, ALL workspace commands re-verify with `--locked`, AND `cargo audit --deny warnings` AND `cargo deny check` exit `0`.

---

## §6 Nebulous Traceability

| Nebulous ID | Scope | Covered By Section(s) | Planned Step(s) / `[USER]` | Disposition |
| :--- | :--- | :--- | :--- | :--- |
| `BUG-0064` | `packaging` | `§5` | `STEP 15F`, `[USER] 15G` | Resolve (`russh >= 0.65` + clean `cargo audit --deny warnings` in CI) |
| `BUG-0065` | `packaging` | `§2`, `§5` | `STEP 15C`, `[USER] 15G` | Resolve (verify green cross-OS CI after 13BA/13BB/14A/15C) |
| `BUG-0079` | `perigee_channels` | `§5` | `STEP 15F` | Resolve (`arboard` `wayland-data-control` feature enabled & locked) |
| `BUG-0090` | `perigee_client` | `§4.2` | `STEP 15E` | Resolve (disconnect `QuicSessionBridge` on mid-handshake cancel) |
| `BUG-0091` | `perigee_common` | `§1.2`, `§4.1` | `STEP 15B`, `STEP 15E` | Resolve (`ProfileStore` uniqueness/trimming; UI half retired) |
| `BUG-0093` | `perigee_common` | `§4.1` | `STEP 15E` | Move `backlog` → `production`; resolve (`import_json` favorites & `ImportParse`) |
| `BUG-0095` | `perigee_client` | `§4.2` | `STEP 15E` | Move `backlog` → `production`; resolve (bound `connect_mtls` with `handshake_timeout`) |
| `TASK-0067` | `packaging` | `§2` | `STEP 15C`, `[USER] 15G` | Resolve (packaging ships `perigee` CLI + `release.yml` tests verified in CI) |
| `TASK-0171` | `packaging` | `§2` | `[USER] 15G` | Resolve (verify hardened `ci.yml` / `release.yml` green on push) |
| `FEAT-0004`, `BUG-0057`, `BUG-0073`, `BUG-0074`, `BUG-0088`, `BUG-0089`, `BUG-0092`, `BUG-0094` | `perigee_ui` / `libcosmic` | `§1.2`, `§3` | `STEP 15B` | Retired on `perigee-ui` & `vendor/libcosmic` deletion (move `BUG-0094` from `backlog` → `production` and close as retired in Phase 15 review) |
