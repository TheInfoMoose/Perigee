# Phase 15 review

- Range: `dd768ef96746c8956dd88115db1d75de79abd237..bf937f9b27bbace048d2e77480e945cd5f777ca1`

## Independent pass

### What was traced
- Read every diff hunk across all modified/added/deleted code, manifest, workflow, packaging, and agent-skill files (`Cargo.toml`, `.cargo/audit.toml`, `deny.toml`, `.gitignore`, `.github/workflows/release.yml`, `crates/perigee-client/src/connect.rs`, `crates/perigee-common/src/store.rs`, `crates/perigee-channels/src/lib.rs`, `crates/perigee-net/{Cargo.toml,src/lib.rs,src/pairing.rs}`, `crates/perigee-link/**`, `crates/perigee-snapshots/**`, `packaging/**`, `.agents/skills/**`, and removals of `crates/perigee-ui/**`, `vendor/libcosmic/**`, `vendor/ST_Rust_Age/**`).
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --all-targets --locked`, `PERIGEE_SMOKE_TEST=1 PERIGEE_BIND_ADDR=127.0.0.1:0 cargo run -p perigee-host --locked`, `cargo audit --no-fetch --deny warnings`, `cargo deny --offline check advisories licenses bans sources`, and `bash -n` on `packaging/linux/AppRun`, `packaging/linux/package-linux.sh`, and `packaging/macos/package-macos.sh`.
- Scanned the diff for sensitive data (zero leaks found) and grepped the repository for stale references to deleted crates/protocols (`perigee-ui`, `libcosmic`, `cosmic-config`, `simply-transfer`, `st-control`, `ST_Rust_Age`).
- Verified `crates/perigee-client/src/connect.rs` cancellation/timeout logic and tests (`test_connect_mtls_bounded_by_handshake_timeout`, `test_reconnect_cancel_mid_handshake_disconnects_bridge`, `test_reconnect_respects_max_attempts`): tests exercise real loopback QUIC sockets and assert server-observed close on mid-handshake cancellation; no existing assertions were weakened.

### Findings

1. **`crates/perigee-common/src/store.rs:153,266-286` (sibling: `:260`) — `regression`**
   - **Trigger:** A `profiles.json` file on disk contains a profile with leading/trailing whitespace around `id` (e.g. `"  prof-1  "`) and a matching `favorite_ids` entry, and the caller invokes `ProfileStore::set_favorite("prof-1", false)`.
   - **Effect:** `load()` calls the newly modified `normalize_favorite_ids()` (which now trims `favorite_ids` to `"prof-1"`) without trimming `catalog.profiles[i].id` (which remains `"  prof-1  "`). `set_favorite()` computes `canonical_id = profile.id.clone()` (`"  prof-1  "`) and runs `catalog.favorite_ids.retain(|fav| fav != &canonical_id)`, which does not match `"prof-1"`. `save(&catalog)` then normalizes `profiles[i].id` to `"prof-1"` and retains `"prof-1"` in `favorite_ids`. `set_favorite("prof-1", false)` returns `Ok(false)` while silently leaving the profile favorited on disk. Additionally, `load()` returns an inconsistent `ProfileCatalog` whose `favorite_ids` do not match untrimmed `profiles[i].id`. At `<base>`, `normalize_favorite_ids()` did not trim, so `set_favorite("prof-1", false)` removed the entry.

2. **`packaging/linux/com.theinfomoose.Perigee.desktop:5`, `packaging/linux/AppRun:27`, `packaging/macos/Info.plist:10`, `packaging/windows/perigee.wxs:53-62` — `regression`**
   - **Trigger:** Launching the installed Linux `.desktop` entry, AppImage (with no arguments), macOS `Perigee.app`, or Windows Start Menu shortcut after `crates/perigee-ui` and `vendor/libcosmic` were removed.
   - **Effect:** At `<base>`, these launchers opened the `perigee-ui` desktop window. At `HEAD`, they invoke `perigee` with no arguments, which resolves to `CliCommand::Help` (`crates/perigee-cli/src/lib.rs:198-200`), prints CLI usage text, and exits immediately with status `0`. No interactive UI or TUI starts from any packaged desktop/app shortcut.

3. **`packaging/linux/package-linux.sh:20`, `packaging/macos/package-macos.sh:17`, `packaging/windows/package-windows.ps1:31` — `new defect`**
   - **Trigger:** `target/<TARGET>/release/` holds both `perigee` and `perigee-host`, and a later `cargo build -p perigee-cli --release` creates a newer `target/release/perigee` without `target/release/perigee-host`.
   - **Effect:** The first branch checks `! -f target/release/perigee || target/<TARGET>/release/perigee -nt target/release/perigee` without verifying `target/release/perigee-host` also exists, so it falls through to `elif`, which then fails because `target/release/perigee-host` is missing. All three packaging scripts exit with `"Compiled binaries not found"` even though `target/<TARGET>/release/` contains a complete pair.

4. **`crates/perigee-link/src/data.rs:79-82`, `crates/perigee-link/src/server.rs:86-88` — `old bug`**
   - **Trigger:** `LinkServer::serve_on` is dropped/cancelled (e.g., whenever `PairingWindow::run` in `crates/perigee-net/src/pairing.rs:178-196` finishes pairing or times out, or `server_task.abort()` is called).
   - **Effect:** `DataPlane::bind` spawns a detached tokio task (`accept_plane.run_accept_loop()`) holding an `Arc<DataPlane>` with `self.endpoint` and never closes the endpoint on drop. Every completed/expired `PairingWindow` leaks its UDP socket (port `4434` by default) and background accept task for the lifetime of the process; starting a second `PairingWindow` on the same port in the same process fails with `AddrInUse`. (Pre-existing in `vendor/ST_Rust_Age`, now promoted into owned workspace crate `perigee-link`.)

5. **`crates/perigee-snapshots/src/linux.rs:25,28,61-67,112-114,278`, `crates/perigee-snapshots/src/windows.rs:34-48,91-95`, `crates/perigee-snapshots/src/macos.rs:48-65` — `old bug`**
   - **Trigger:** Using `SnapshotDriver` methods on Linux, Windows, or macOS now that `perigee-snapshots` is an owned workspace crate.
   - **Effect:**
     - Linux (`linux.rs:61-67,112-114`): passes unescaped `dev_path`/`mount_point`/`snapshot.id` into `sh -c` (shell command injection risk if `snapshot.id` contains metacharacters), calls `.unwrap()` on `SystemTime::now().duration_since(UNIX_EPOCH)` (`:28`), and retains the legacy `st_snap_` prefix (`:25,278`).
     - Windows (`windows.rs:34-48,91-95`): interpolates `drive` and `snapshot.id` directly into PowerShell `-Command` strings without escaping single quotes.
     - macOS (`macos.rs:51-54,58-65`): hardcodes literal `"id-placeholder"` in `Snapshot.mount_point` instead of `id`, and `resolve_snapshot_path` ignores the snapshot and returns `original_path`.
     (Pre-existing in `vendor/ST_Rust_Age`, now promoted into owned workspace crate `perigee-snapshots`.)

6. **`crates/perigee-link/src/client.rs:143` — `old bug`**
   - **Trigger:** `LinkClient::connect` calls `handle.authenticate_publickey("st", key_with_alg)`.
   - **Effect:** Leftover Simply Transfer SSH username `"st"`. Server ignores `_user` in `auth_publickey`, so there is no runtime error today, but it is inconsistent with the `perigee-control/1` / `perigee-link` rename.

7. **`README.md:7,17,22,24-25,125-126,128,131` — `regression`**
   - **Trigger:** Reading `README.md` in the repository or as bundled by `packaging/windows/perigee.wxs:67`.
   - **Effect:** Still describes `perigee-ui`, `vendor/libcosmic`, and `simply-transfer-link` as active workspace components after all three were deleted in Phase 15.

### What was NOT checked
- Cross-compilation or live execution on Windows (`windows-latest`) and macOS (`macos-latest`) — only Linux host compilation/tests were run locally.
- Live GitHub Actions workflow runs (`ci.yml` / `release.yml`) and online `cargo-audit` / `cargo-deny` advisory database fetch (ran offline against local cached advisory DB).
- Packaging artifact generation (`dpkg-deb`, `rpmbuild`, `appimagetool`, `hdiutil`, `wix`).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step compliance
- **STEP 15A (`TASK-0202`) — Met:** `crates/perigee-snapshots` and `crates/perigee-link` migrated into workspace ownership matching `.phased/interfaces/phase-15.md` §1.1; `vendor/ST_Rust_Age/` (including `simply-transfer-crypto`) deleted; `perigee-net` rewired; `"perigee-control/1"` and `b"perigee-link"` verified end-to-end by `test_perigee_link_control_subsystem_and_alpn`.
- **STEP 15B (`TASK-0203`) — Met:** `crates/perigee-ui/`, `vendor/libcosmic/`, `.agents/skills/perigee-cosmic-iced-ui/`, `[workspace].exclude`, `[patch."https://github.com/pop-os/libcosmic"]`, UI-only deps, and `deny.toml` `allow-git` entry deleted matching §1.2; `wgpu` + `winit` preserved; 9-crate workspace compiles and passes `--locked`.
- **STEP 15C (`TASK-0204`, restaged once via `TASK-0208`) — Met (with minor defect, Finding #3):** `perigee-ui` removed from `.github/workflows/release.yml` and all 8 Linux/macOS/Windows packaging files matching §2; Linux `Requires: acl`, systemd units, macOS `_perigee`, and Windows `NT AUTHORITY\LocalService` intact. **Deferral/amendment (`TASK-0208`, `1d2c1bb`):** switching the `POST_GATE` check from `! grep -q 'perigee-ui'` to `! grep -qw 'perigee-ui'` to avoid false-matching `perigee-uinput.conf` / `60-perigee-uinput.rules` is sound — **ratify**.
- **STEP 15D (`TASK-0205`) — Met:** All 13 `.rocket/` components, unique `(col, row)` coordinates in `8x6`, `parent_id` fields, 7 `kind = "contains"` edges (`perigee_core` -> 6 crates; `perigee_cli` -> `perigee_tui`), functional edges, and preserved `FEAT-*` bindings match §3.
- **STEP 15E (`TASK-0206`) — Met with regression (Finding #1):** `ImportParse`, `save`/`upsert` `friendly_name` uniqueness & trimming, `import_json` remapped `favorite_ids`, unified `handshake_timeout` across `connect_mtls` + session activation, and mid-handshake cancel `bridge.disconnect` all match §4.1–§4.2, except `load()` now trims `favorite_ids` while leaving `profiles[i].id` untrimmed, breaking `set_favorite(id, false)` on legacy whitespace-padded IDs (Finding #1).
- **STEP 15F (`TASK-0207`) — Met:** `russh 0.66.2` (with `VerifiedPublicKey` adaptation in `crates/perigee-link/src/server.rs`), `arboard` `wayland-data-control`, `serde 1.0.230`, `serde_json 1.0.157`, `ratatui 0.30.2`, `crossterm 0.29.0` locked matching §5; `.cargo/audit.toml` `ignore = []`, `deny.toml` `db-path = "~/.cargo/advisory-dbs"` / `ignore = []` / `allow-git = []`; offline `cargo audit --no-fetch --deny warnings` and `cargo deny --offline check` exit `0`.
- **`[USER] 15G` (CI confirmation):** `origin/main` is at `HEAD` (`bf937f9`). Local static/test/offline-audit gates are green; GitHub Actions CI run status across `ubuntu-latest`, `windows-latest`, and `macos-latest` requires operator confirmation before closing `BUG-0064`, `BUG-0065`, `TASK-0067`, and `TASK-0171`.

### Nebulous lifecycle stage check
- `neb stage --json` reports `active_phase = "production"` (`14 / 50` completed; `pre_production` `257 / 257`; `post_production` `0 / 1`; `backlog` `0 / 7`), matching `**Nebulous stage:** production`.
- Per `### Future phases`, `production -> post_production` occurs only after Phases 15–18 (Linux compressed video default, Windows host/client, cross-platform TUI) are completed and user-verified. Only pre-release tag `v0.0.3-rc1` exists.
- **Result:** Stay in `production` (no stage transition due).

### Rocket Bench hierarchy check
- `rktb --path /srv/devshare/Perigee audit --strict` exits `0` with **zero `[ERROR]`** and **zero `[WARN] HierarchyDrift`** findings (3 expected `[WARN]` lines for unpushed local features on newly created `perigee_core`, `perigee_snapshots`, `perigee_tui`).

### Finding origins
1. Finding #1 (`crates/perigee-common/src/store.rs:153,266-286` — `set_favorite` fails to unfavorite padded-ID profile): **`coder`**
2. Finding #2 (`packaging/**` launchers invoke `perigee` help and exit): **`plan`** (deliberate Phase 15 retirement of `perigee-ui` ahead of Phase 18 `perigee-tui`)
3. Finding #3 (`packaging/{linux,macos,windows}` `BIN_DIR` freshness fallback): **`coder`**
4. Finding #4 (`crates/perigee-link/src/data.rs:79-82`, `server.rs:86-88` — `DataPlane` UDP socket/task leak on drop): **`pre-existing`** (migrated from `vendor/ST_Rust_Age`)
5. Finding #5 (`crates/perigee-snapshots/src/{linux,windows,macos}.rs` — shell/PowerShell interpolation, `.unwrap()`, macOS `"id-placeholder"` stub, `st_snap_` prefix): **`pre-existing`** (migrated from `vendor/ST_Rust_Age`)
6. Finding #6 (`crates/perigee-link/src/client.rs:143` — legacy `"st"` SSH username): **`pre-existing`**
7. Finding #7 (`README.md` stale `perigee-ui`/`libcosmic`/`simply-transfer-link` prose): **`plan`** (already tracked by open `TASK-0174` for Phase 16)

## Finding Triage Cards

### Card 1 — `ProfileStore::set_favorite(id, false)` fails to unfavorite whitespace-padded profile IDs loaded from disk
- **Class:** `regression`
- **Origin:** `coder`
- **Location:** `perigee_common` — `crates/perigee-common/src/store.rs:153,266-286` (sibling: `:260`)
- **Impact:** Runtime — if `profiles.json` contains a legacy/hand-edited whitespace-padded `id` (e.g. `"  prof-1  "`), `load()` trims `favorite_ids` but not `profiles[i].id`, so `set_favorite("prof-1", false)` returns `Ok(false)` while leaving the profile favorited on disk.
- **Fix sketch:** Compare/store trimmed IDs in `set_favorite` and `remove` (or trim `profile.id`/`friendly_name`/`host_address` on `load()`), and add a unit test unfavoriting a padded-ID disk file. Blast radius: `crates/perigee-common/src/store.rs` (1 file).
- **Recommended disposition:** **`next-phase`** (`production/perigee_common`, `medium`) — direct Phase 15 regression in shared storage code; trivial 1-file fix in Phase 16.

### Card 2 — `perigee-link` `DataPlane::bind` leaks UDP socket and accept-loop task when `LinkServer::serve_on` is dropped
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_link` — `crates/perigee-link/src/data.rs:79-82`, `crates/perigee-link/src/server.rs:86-88`
- **Impact:** Runtime (multi-pair in-process) — every completed/expired `PairingWindow::run` drops `serve_on` without closing `DataPlane.endpoint` or aborting its `run_accept_loop` task, leaking UDP port `4434` for process lifetime; harmless for one-shot `perigee-host pair` CLI, but breaks repeated in-process pairing (e.g. Phase 18 TUI or host daemon).
- **Fix sketch:** Store the accept task `JoinHandle` / close `endpoint` in a `Drop` guard on `DataPlane` (or tie `DataPlane` lifetime to `serve_on` cancellation via `tokio::select!`) and avoid binding a UDP data plane in pairing-only sessions. Blast radius: `crates/perigee-link/src/{data.rs,server.rs}` (2 files).
- **Recommended disposition:** **`backlog`** (`backlog/perigee_link`, `medium`) — pre-existing from `ST_Rust_Age` and non-blocking for Phase 16/17, but must be pulled in before in-process pairing in Phase 18 or `FEAT-0007`.

### Card 3 — `perigee-snapshots` `SnapshotDriver` shell/PowerShell command interpolation, `.unwrap()`, macOS placeholder mount, and `st_snap_` prefix
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_snapshots` — `crates/perigee-snapshots/src/linux.rs:25,28,61-67,112-114,278`, `crates/perigee-snapshots/src/windows.rs:34-48,91-95`, `crates/perigee-snapshots/src/macos.rs:48-65`
- **Impact:** Runtime (currently dormant) — `perigee-link` only calls `list_local_volumes()` / `resolve_owning_volume()` today; once `SnapshotDriver` is wired for `FEAT-0007`, Linux/Windows pass unescaped strings to `sh -c` / PowerShell `-Command`, Linux can panic on pre-epoch clock `.unwrap()`, and macOS returns a literal `"id-placeholder"` mount path.
- **Fix sketch:** Validate/restrict `snapshot.id` and `volume_path` characters, resolve `/dev/mapper/*-<snap>` in Rust (`read_dir`) instead of `sh -c`, escape PowerShell inputs, replace `st_snap_` with `perigee_snap_`, and implement or mark unsupported macOS snapshot path resolution. Blast radius: `crates/perigee-snapshots/src/{linux,windows,macos}.rs` (3 files).
- **Recommended disposition:** **`backlog`** (`backlog/perigee_snapshots`, `medium`) — pre-existing dormant code; must be hardened before `SnapshotDriver` is exposed in Phase 20+ (`FEAT-0007`).

### Card 4 — Packaging scripts fail when `target/release/perigee` is newer than `target/<TARGET>/release/perigee` without `target/release/perigee-host`
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `packaging` — `packaging/linux/package-linux.sh:20`, `packaging/macos/package-macos.sh:17`, `packaging/windows/package-windows.ps1:31`
- **Impact:** Runtime (local dev builds only) — clean CI builds only populate `target/<TARGET>/release/`, so CI is unaffected; a local dev who runs `cargo build -p perigee-cli --release` after a target-tripled release build hits `"Compiled binaries not found"` despite a complete pair existing in `target/<TARGET>/release/`.
- **Fix sketch:** Guard the fallback freshness comparison on both `target/release/perigee` AND `target/release/perigee-host` existing (and compare both or either). Blast radius: 3 packaging scripts (`package-linux.sh`, `package-macos.sh`, `package-windows.ps1`).
- **Recommended disposition:** **`backlog`** (`backlog/packaging`, `low`) — narrow local-only partial-build edge case; does not affect CI or release builds.

### Card 5 — Packaged desktop/AppImage/macOS/Windows shortcuts invoke `perigee` with no args (prints CLI help and exits)
- **Class:** `regression`
- **Origin:** `plan`
- **Location:** `packaging` — `packaging/linux/com.theinfomoose.Perigee.desktop:5`, `packaging/linux/AppRun:27`, `packaging/macos/Info.plist:10`, `packaging/windows/perigee.wxs:53-62`
- **Impact:** Runtime — launching installed GUI shortcuts immediately exits after printing usage text instead of opening an interactive UI.
- **Fix sketch:** Implemented by Phase 18 (`crates/perigee-tui`) wiring interactive TUI launch as the default `perigee` TTY entrypoint.
- **Recommended disposition:** **`drop`** — deliberate transitional state per 2026-12-20 decision D3 (`perigee-ui` retired in Phase 15, replaced by Phase 18 `perigee-tui`).

### Card 6 — `crates/perigee-link/src/client.rs:143` retains legacy `"st"` SSH auth username
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_link` — `crates/perigee-link/src/client.rs:143`
- **Impact:** Cosmetic only — server ignores `_user` in `auth_publickey`, zero runtime impact.
- **Fix sketch:** Change `"st"` to `"perigee"` in `LinkClient::connect`. Blast radius: 1 line in `crates/perigee-link/src/client.rs`.
- **Recommended disposition:** **`drop`** — zero runtime impact; can be touched opportunistically when `perigee-link` is next edited.

### Card 7 — `README.md` still references deleted `perigee-ui`, `vendor/libcosmic`, and `simply-transfer-link`
- **Class:** `regression`
- **Origin:** `plan`
- **Location:** `docs_and_scripts` — `README.md:7,17,22,24-25,125-126,128,131`
- **Impact:** Documentation (also bundled in Windows MSI via `packaging/windows/perigee.wxs:67`) describes deleted crates as active.
- **Fix sketch:** Update `README.md` in Phase 16 under existing open item `TASK-0174`.
- **Recommended disposition:** **`drop`** — duplicate of existing open item `TASK-0174` (`production/docs`), already scheduled for Phase 16.

## Handoff

- **Verdict:** PASS WITH FOLLOW-UPS (`STEP 15A`–`15F` met locally; `STEP 15C` restage `TASK-0208` ratified; `[USER] 15G` CI passed `security-audit`, `lint-and-fmt`, and Linux `Test`, while Windows and macOS `Test` failed on missing `Cargo.toml` features).
- **Nebulous stage:** `production` (no transition; `production -> post_production` after Phases 15–18).
- **Rocket Bench:** `rktb audit --strict` clean (zero `[ERROR]`, zero `HierarchyDrift`); `rktb pull` synced.
- **Filed `next-phase` (`production`, `pending`):**
  - `BUG-0097` (`critical`, `perigee_host`): Windows CI fails at `crates/perigee-host/src/backends/windows.rs:452` (`IDXGIOutput::GetDesc` missing `Win32_Graphics_Gdi` in root `Cargo.toml`).
  - `BUG-0098` (`critical`, `perigee_host`): macOS CI fails at `crates/perigee-host/src/backends/macos.rs:285-286` (`objc2_metal::MTLPixelFormat` and `objc2_quartz_core::CAMetalLayer` features missing in root `Cargo.toml`).
  - `BUG-0096` (`medium`, `perigee_common`): `ProfileStore::set_favorite(id, false)` fails to unfavorite legacy whitespace-padded IDs loaded from disk (`crates/perigee-common/src/store.rs:153,266-286`).
- **Filed `backlog` (`pending`):**
  - `BUG-0099` (`medium`, `perigee_link`): `DataPlane::bind` leaks UDP socket + accept-loop task when `LinkServer::serve_on` drops (resolve before in-process multi-pair in Phase 18 / `FEAT-0007`).
  - `BUG-0100` (`medium`, `perigee_snapshots`): Harden `SnapshotDriver` (`sh -c` / PowerShell interpolation, `SystemTime::unwrap`, macOS `"id-placeholder"` stub, `st_snap_` prefix) before `FEAT-0007`.
  - `BUG-0101` (`low`, `packaging`): Packaging scripts `BIN_DIR` lookup fails on partial local `target/release/perigee` builds without `perigee-host`.
- **Closed / Retired:** Closed `BUG-0064`, `BUG-0065`, `BUG-0079`, `BUG-0090`, `BUG-0091`, `BUG-0093`, `BUG-0095`, `TASK-0171`; retired `FEAT-0004`, `BUG-0057`, `BUG-0073`, `BUG-0074`, `BUG-0088`, `BUG-0089`, `BUG-0092`, `BUG-0094`. `TASK-0067` stays open until Windows/macOS CI is green after `BUG-0097` + `BUG-0098`.
- **Deferred steps to re-split:** None.
- **Next action:** Open a fresh `Neon High` session with `/phase-plan` to fold `BUG-0097`, `BUG-0098`, and `BUG-0096` into Phase 16 (alongside Linux live compressed video default, `TASK-0173`, `TASK-0174`, and live Wayland + CI green verification).
