# Phase 14 review

Range: `b9bf3301e3cae8c5c03bebfe8a1105625e2d286c..b0bbc948ee46a108d78f302aba1a86083c6949c6`

## Independent pass

### Findings

1. **Corrupt or future-schema `profiles.json` is silently overwritten on next UI mutation** (`new defect`)
   - **Location:** `crates/perigee-ui/src/app.rs:300-340`, `crates/perigee-ui/src/app.rs:429-439`
   - **Trigger:** Launch `perigee-ui` (`init_in_config_dir` or `with_profile_store`) when `<config_dir>/profiles.json` exists but fails `ProfileStore::load()` (e.g., malformed JSON or `UnsupportedSchemaVersion`), then perform any UI mutation that invokes `auto_persist_profiles()` (add profile, duplicate, delete, toggle favorite).
   - **Effect:** `init_in_config_dir` / `with_profile_store` logs a warning, leaves `connection_cards` empty with no user-visible error, and still attaches `self.profile_store = Some(store)`. The next `auto_persist_profiles()` call invokes `store.save(&catalog)` with only the new in-memory cards, atomically overwriting and destroying the existing `profiles.json` on disk without backup or warning.

2. **Saving a profile with empty `host_address` in `perigee-ui` permanently wedges `ProfileStore` persistence** (`regression`)
   - **Location:** `crates/perigee-ui/src/app.rs:429-439`, `crates/perigee-ui/src/app.rs:611-646`, `crates/perigee-common/src/store.rs:153-163`
   - **Trigger:** Open the Add Desktop modal (`AddDesktopModalState::default()` leaves `host_input` empty), click Save (`Message::SaveConnectionProfile`) with empty or whitespace-only `host_input`, then perform any subsequent valid mutations (add a valid desktop, toggle favorite, delete another card).
   - **Effect:** Before this phase, `cosmic-config` serialized `Vec<ConnectionProfile>` without rejecting empty hosts. Now `Message::SaveConnectionProfile` pushes the invalid card into `self.connection_cards`, and `auto_persist_profiles()` calls `ProfileStore::save(&catalog)`, which rejects the entire catalog with `ProfileStoreError::InvalidProfile` and logs-and-swallows the error. Because the invalid card remains in `self.connection_cards`, every subsequent mutation in the session also fails `store.save(&catalog)` and is silently lost on exit.

3. **Cancelling `connect_with_reconnect_using` during an in-flight handshake leaks `QuicSessionBridge` tasks and QUIC connection** (`new defect`)
   - **Location:** `crates/perigee-client/src/connect.rs:262-309`, `crates/perigee-client/src/connect.rs:410-421`, `crates/perigee-client/src/bridge.rs:10-39`
   - **Trigger:** Signal `cancel_rx = true` while `connect_with_channel_manager(...)` inside `tokio::select!` has already completed QUIC connect (`line 255`) and spawned `QuicSessionBridge::spawn_with_channel_manager` (`line 262`), and is awaiting the handshake `wait_result` (`lines 270-287`).
   - **Effect:** `tokio::select!` drops the in-flight `connect_with_channel_manager` future. Because `QuicSessionBridge` has no `Drop` implementation (`bridge.rs:10` documents `disconnect()` as the sole teardown path), the live QUIC connection and all spawned bridge/pipeline/clipboard tasks continue running detached in the background.

4. **Cross-frontend `friendly_name` uniqueness and ID-trimming mismatch between `ProfileStore::save` (`perigee-ui`) and `ProfileStore::upsert` (`perigee-cli`)** (`new defect`)
   - **Location:** `crates/perigee-common/src/store.rs:153-173`, `crates/perigee-common/src/store.rs:199-231`, `crates/perigee-common/src/store.rs:389-399`, `crates/perigee-ui/src/app.rs:611-646`, `crates/perigee-ui/src/app.rs:705-720`
   - **Trigger:** In `perigee-ui`, save two profiles with the same `friendly_name` (via `ConfigureConnection` + `SaveConnectionProfile`, calling `DuplicateConnection` twice on one card, or adding two same-named cards), then run `perigee profile edit <id> --host <new>` in `perigee-cli`. (Sibling: call `ProfileStore::upsert` with leading/trailing whitespace on an existing profile's `id`.)
   - **Effect:** `ProfileStore::save` checks only duplicate `id`, allowing `perigee-ui` to persist duplicate `friendly_name` entries. `ProfileStore::upsert` rejects case-insensitive `friendly_name` collisions against any sibling ID, so `perigee profile edit <id> --host ...` fails with `DuplicateProfile` even when `--name` is unchanged, and `perigee connect <name>` ambiguously resolves only the first entry. In the ID-trimming sibling, `upsert` matches `id.trim()` but stores untrimmed `profile.id`, while `normalize_favorite_ids` compares untrimmed `id.as_str()`, silently dropping the favorite flag.

5. **`ProfileStore::import_json` discards `favorite_ids` and misattributes malformed-input errors to `self.path`** (`new defect`)
   - **Location:** `crates/perigee-common/src/store.rs:282-313`, `crates/perigee-common/src/store.rs:331-359`
   - **Trigger:** Export a catalog containing favorited profiles via `ProfileStore::export_json()` and import it into another store via `ProfileStore::import_json(&exported)`, or pass invalid JSON to `import_json`.
   - **Effect:** `import_json` drops `imported_catalog.favorite_ids` on line 303, so favorites do not survive `export` → `import` even into an empty store. On invalid JSON, `ProfileStoreError::Parse { path: self.path.clone(), source }` reports the local `profiles.json` store path instead of the imported payload, misleading users into thinking their local store is corrupt.

6. **`PerigeeApp::init` legacy migration leaks across `PERIGEE_CONFIG_DIR` isolation, and `init_in_config_dir` does not bind `session_controller`'s config dir** (`new defect`)
   - **Location:** `crates/perigee-ui/src/app.rs:159-177`, `crates/perigee-ui/src/app.rs:300-322`, `crates/perigee-ui/src/app.rs:1410-1418`, `crates/perigee-ui/src/lib.rs:62-75`
   - **Trigger:** (a) Launch `perigee-ui` with `PERIGEE_CONFIG_DIR=/tmp/isolated` on a machine that has legacy `~/.config/cosmic/io.perigee.RemoteDesktop/v1/connection_profiles`; (b) call `PerigeeApp::init_in_config_dir(core, Some(custom_dir))` and open Trust settings or connect; (c) run `cargo test -p perigee-ui` with `PERIGEE_CONFIG_DIR` set in the shell.
   - **Effect:** (a) `cosmic_config::Config::resolve_config_root()` ignores `PERIGEE_CONFIG_DIR`, so `init()` imports the user's real desktop legacy profiles into the isolated `PERIGEE_CONFIG_DIR/profiles.json`; (b) `init_in_config_dir` binds `profile_store` to `custom_dir` without calling `app.session_controller.set_config_dir(dir)`, leaving Trust management and `identity.key`/`known_hosts` pointing at the global default config dir; (c) `headless_fixture_runner()` sets `XDG_CONFIG_HOME` only (not `PERIGEE_CONFIG_DIR`), allowing tests to touch the developer's `PERIGEE_CONFIG_DIR` if set.

7. **Long profile names overflow `CLASS_CONNECTION_CARD` and narrow viewports; new UI layout test does not assert containment** (`test defect` masking `old bug`)
   - **Location:** `crates/perigee-ui/src/app.rs:1108`, `vendor/libcosmic/src/layout.rs:328-339`, `vendor/libcosmic/src/layout.rs:1218-1231`, `crates/perigee-ui/src/lib.rs:485-528`
   - **Trigger:** Render a profile with a `friendly_name` of ≥25 characters (e.g., the 53-character `long_name` in `test_profile_store_shared_with_cli_and_narrow_viewport_render`) in `view_connection_grid()` at `1440x900` or `448x600`.
   - **Effect:** `CLASS_CONNECTION_CARD` has `max_size.width = 220.0` with `14.0` padding (≤`192.0 px` inner width), while `WidgetNode::Text` at size `14` lays out at `chars * 14.0 * 0.56` (`7.84 px/char`) with `flex_shrink: 0.0` and no wrapping/truncation (`53 * 7.84 = 415.52 px`, overflowing the card by `223.5 px` at all viewport widths and overflowing the `448 px` viewport horizontally). `test_profile_store_shared_with_cli_and_narrow_viewport_render` only asserts `width > 0.0 && height > 0.0` on root/group/card boxes and never asserts text-box containment inside the card or viewport.

8. **Loopback host-restart auto-reconnect test starts the second host before invoking reconnect, never exercising retry/backoff recovery** (`test defect`)
   - **Location:** `crates/perigee-cli/tests/loopback.rs:698-766`
   - **Trigger:** Review `test_real_host_restart_auto_reconnect_resumes_video`.
   - **Effect:** `host_task2` is bound and spawned on `addr` (lines 699-719) before `connect_with_reconnect_using` is called (line 749). Reconnect succeeds on attempt 1 immediately after the initial 50 ms sleep, and `saw_reconnecting` passes because `SessionState::Reconnecting { attempt: 1 }` is emitted unconditionally before attempt 1. A defect breaking attempt 2+ retries against a restarting host would still pass this integration test (multi-attempt retry is only exercised in `perigee-client`'s unit test `test_connect_with_reconnect_recovers_and_publishes_reconnecting_state`).

9. **`test_connect_with_reconnect_respects_max_attempts_and_cancel` stalls ~20 s because `handshake_timeout` does not bound QUIC transport connect** (`test defect` / `old bug`)
   - **Location:** `crates/perigee-client/src/connect.rs:254-260`, `crates/perigee-client/src/connect.rs:767-810`
   - **Trigger:** Run `cargo test -p perigee-client --locked` (observed `perigee-client` unit suite duration: `20.09s`, vs `<2.1s` for all other crates).
   - **Effect:** The test sets `options.handshake_timeout = Duration::from_millis(200)` and `max_attempts: Some(2)` against an unreachable loopback UDP port, but `QuicClientTransport::connect_mtls` does not honor `options.handshake_timeout` (it waits for `quinn`'s full ~10 s handshake timeout per attempt). This adds ~20 s to every workspace test run and reflects a pre-existing timeout gap when connecting to silent/firewalled hosts with `--timeout`.

### What was verified vs. not checked
- **Checked:** Full diff across all 14 non-tracker/non-plan changed files (`crates/perigee-common`, `crates/perigee-ui`, `crates/perigee-client`, `crates/perigee-cli`, `Cargo.lock`, `.cargo/audit.toml`, `.github/workflows/ci.yml`, `.github/workflows/release.yml`), sensitive-data scan (zero real IPs/hosts/credentials/internal paths found; RFC 5737 `192.0.2.x` and `example.com` used throughout), and full workspace static/test gate (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --all-targets --locked` — all passed).
- **Not checked:** Live GitHub Actions workflow execution (`actions/checkout@v6`, `actions/upload-artifact@v6`, `actions/download-artifact@v7`, apt package availability on `ubuntu-latest`/`ubuntu-24.04-arm`), live `cargo audit --deny warnings` / `cargo deny check` against the online RustSec advisory database (offline sandbox), and live Wayland/COSMIC interactive GUI/viewer window execution.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification (STEPS 14A–14F)
- **STEP 14A (`TASK-0194`) — Met:** `.cargo/audit.toml` ignores `RUSTSEC-2026-0543` alongside `RUSTSEC-2026-0495`; `.github/workflows/ci.yml` and `.github/workflows/release.yml` include `timeout-minutes`, Node 24 actions (`checkout@v6`, `upload-artifact@v6`, `download-artifact@v7`), Linux GStreamer headers/AV1 test plugins, trimmed unused `-dev` packages, and `cargo test --workspace --all-targets --locked` in `release.yml`. Live CI + `cargo audit`/`cargo deny` verification remains gated on `[USER] 14G`.
- **STEP 14B (`TASK-0195`) — Met with contract/design gaps (Findings #4, #5):** All required types, methods, `0o600` atomic writes, and 3 unit tests are implemented and passing. However, `ProfileStore::save` only checks duplicate `id` while `ProfileStore::upsert` enforces case-insensitive `friendly_name` uniqueness (cross-frontend mismatch with `perigee-ui`, Finding #4), and `import_json` drops `favorite_ids` and attributes parse errors to `self.path` (Finding #5).
- **STEP 14C (`TASK-0196`, deferred once & restaged via `TASK-0200`) — Met:** `perigee-common` workspace edge added cleanly to `crates/perigee-cli/Cargo.toml` + `Cargo.lock` (zero external version drift); `USAGE`, `ProfileCommand`, `run_profile_command`, `ConnectArgs::auto_reconnect`, `ResolvedConnectTarget`, `resolve_connect_args`, `client_auth_for_target`, `main.rs`, `loopback.rs` callsite, and 3 unit tests all implemented and passing.
  - **Deferral ratification (`.phased/deferred/14C.md`, `TASK-0200`):** Initial deferral was a genuine plan scope omission (`crates/perigee-cli/tests/loopback.rs` `ConnectArgs` literal). `phase-issue` (`fc3d5a3`) added `loopback.rs` to `ALLOWED_FILES` and restaged `14C` + `14F`; **ratify**.
- **STEP 14D (`TASK-0197`) — Met with defects (Findings #1, #2, #6, #7):** `profile_store`, `new_empty`, `with_profile_store`, `init_in_config_dir`, `migrate_legacy_cosmic_config_to_store`, empty production startup (no fake demo cards), `auto_persist_profiles`, `ImportConnections` reload, and 3 tests in `crates/perigee-ui/src/lib.rs` all implemented and passing.
  - **Deviations / defects not caught by validator:** (a) Attaching `Some(store)` after a `store.load()` failure causes silent overwrite/data loss on next mutation (Finding #1); (b) `SaveConnectionProfile` accepts empty `host_address`, permanently wedging `ProfileStore::save` for the session (Finding #2); (c) `Application::init` legacy migration leaks across `PERIGEE_CONFIG_DIR`, `init_in_config_dir` does not call `session_controller.set_config_dir`, and `headless_fixture_runner` does not isolate `PERIGEE_CONFIG_DIR` (Finding #6); (d) `test_profile_store_shared_with_cli_and_narrow_viewport_render` only asserts `width > 0.0 && height > 0.0` while ≥25-char names overflow `CLASS_CONNECTION_CARD` and the `448px` viewport (Finding #7).
- **STEP 14E (`TASK-0198`) — Met with defects (Findings #3, #9):** `SessionState::Reconnecting` doc comment, `ReconnectPolicy`, `connect_with_reconnect`, `connect_with_reconnect_using`, and 3 tests implemented and passing. Racing `connect_with_channel_manager` in `tokio::select!` drops `QuicSessionBridge` without teardown if cancelled mid-handshake (Finding #3), and `connect_mtls` does not honor `options.handshake_timeout`, causing `test_connect_with_reconnect_respects_max_attempts_and_cancel` to stall ~20 s (Finding #9).
- **STEP 14F (`TASK-0199`, deferred on `PRE_GATE` then restaged) — Met with test defect (Finding #8):** Headless `run_connect` and `--window` persistent video/input forwarders + reconnect loops and `test_real_host_restart_auto_reconnect_resumes_video` implemented and passing. The loopback test starts `host_task2` before calling `connect_with_reconnect_using`, so multi-attempt retry recovery is not exercised there (Finding #8).
  - **Deferral ratification (`.phased/deferred/14F.md`):** Deferred solely due to `14C`'s `PRE_GATE` dependency; restaged and completed cleanly; **ratify**.
- **Unrequested changes / forbidden paths:** None. Working tree is clean (`git status --short` empty).

### Origin attribution for independent findings
- **Finding #1:** `plan` (STEP 14D specified logging `warn!` and still setting `self.profile_store = Some(store)` on load error)
- **Finding #2:** `coder` + `plan` (switching UI to validating `ProfileStore::save` without guarding empty `host_input` in `SaveConnectionProfile`)
- **Finding #3:** `plan` + `coder` (STEP 14E specified racing `connect_with_channel_manager` in `select!` without accounting for `QuicSessionBridge` lacking `Drop` teardown)
- **Finding #4:** `plan` + `coder` (STEP 14B specified unique-ID-only `save` alongside unique-name `upsert`, plus UI duplicate-name writers and untrimmed ID mismatch)
- **Finding #5:** `plan` + `coder` (STEP 14B `import_json` spec omitted `favorite_ids` preservation; coder reused `self.path` on import parse errors)
- **Finding #6:** `coder` + `plan` (legacy migration and `headless_fixture_runner` ignored `PERIGEE_CONFIG_DIR`; `init_in_config_dir` omitted `session_controller.set_config_dir`)
- **Finding #7:** `pre-existing` (card text rendering) + `plan`/`coder` (STEP 14D layout test did not assert text-box containment)
- **Finding #8:** `plan` (STEP 14F ordered `host_task2` bind before `connect_with_reconnect_using`)
- **Finding #9:** `pre-existing` (`connect_with_channel_manager` QUIC dial timeout) + `coder` (test setup)

### Nebulous lifecycle stage check
- `neb --root /srv/devshare/Perigee stage --json`: `active_phase = "production"` (`pre_production`: 257/257 closed; `production`: 35 total / 7 closed; `post_production`: 1 pending; `backlog`: 6 pending).
- Plan header: `**Nebulous stage:** production`.
- Core `production` features and user-gated verifications (`FEAT-0004`, `FEAT-0005`, `FEAT-0006`, `FEAT-0007`, `FEAT-0008`, `FEAT-0011`, `[USER] 14G`, `[USER] 14H`) remain open. **Stay in `production`** (no stage transition proposed).

### Rocket Bench hierarchy check
- `.rocket/` was not modified in Phase 14 (`perigee_cli -> perigee_common` edge already modeled in `.rocket/project.toml:82-86`).
- `rktb --path /srv/devshare/Perigee audit --strict`: `No audit findings.` (exit 0; zero `[ERROR]`, zero `[WARN] HierarchyDrift`).

### `Advances:` closure check
- All Phase 14 step tasks (`TASK-0194`–`TASK-0200`) are already `closed`.
- Parent items (`BUG-0064`, `BUG-0065`, `BUG-0073`, `TASK-0067`, `TASK-0171`, `FEAT-0005`) should **remain open** pending Phase 14b fixes (#1–#4, #6) and `[USER] 14G` / `[USER] 14H` live verification. **Zero `Advances:` items proposed to close.**

## Finding Triage Cards

### Card 1 — Silent overwrite of corrupt/future-schema `profiles.json` on next UI mutation
- **Class:** `new defect` | **Origin:** `plan` | **Severity:** `high`
- **Location:** `perigee_ui` (`crates/perigee-ui/src/app.rs:300-340, 429-439`)
- **Impact:** Concrete runtime data loss — a malformed or newer-schema `profiles.json` is silently replaced with an empty/partial catalog on the next UI mutation.
- **Fix sketch:** Track `profile_store_load_error: Option<String>` when `store.load()` fails on an existing file and block `auto_persist_profiles()` from overwriting disk until recovered; surface a clear UI status/error notice. Blast radius: `crates/perigee-ui/src/app.rs`, `crates/perigee-ui/src/lib.rs`.
- **Recommended disposition:** **`next-phase`** — prevents silent user data loss before live verification (`[USER] 14H`).

### Card 2 — Empty `host_address` in UI Add Desktop modal wedges `ProfileStore` persistence
- **Class:** `regression` | **Origin:** `coder` + `plan` | **Severity:** `high`
- **Location:** `perigee_ui` (`crates/perigee-ui/src/app.rs:429-439, 611-646`)
- **Impact:** Concrete runtime regression — clicking Save with empty `host_input` leaves a poisoned card in `connection_cards` that makes every subsequent `store.save(&catalog)` fail silently for the rest of the session.
- **Fix sketch:** Reject empty/whitespace `host_input` (and derived `friendly_name`) in `Message::SaveConnectionProfile` before mutating `connection_cards`, keeping the modal open with validation feedback. Blast radius: `crates/perigee-ui/src/app.rs`, `crates/perigee-ui/src/modal.rs`, `crates/perigee-ui/src/lib.rs`.
- **Recommended disposition:** **`next-phase`** — direct Phase 14 regression breaking `BUG-0073` persistence guarantee.

### Card 3 — Cancelling `connect_with_reconnect_using` mid-handshake leaks `QuicSessionBridge` tasks
- **Class:** `new defect` | **Origin:** `plan` + `coder` | **Severity:** `medium`
- **Location:** `perigee_client` (`crates/perigee-client/src/connect.rs:262-309, 410-421`, `crates/perigee-client/src/bridge.rs:10-39`)
- **Impact:** Concrete runtime resource leak — cancelling reconnect while awaiting `AuthResponse` drops `QuicSessionBridge` without calling `disconnect()`, stranding the QUIC connection and spawned pump/clipboard tasks.
- **Fix sketch:** Thread `cancel_rx` into an internal cancellable connect helper so mid-handshake cancellation explicitly awaits `bridge.disconnect("reconnect cancelled")` before returning `Err`. Blast radius: `crates/perigee-client/src/connect.rs`.
- **Recommended disposition:** **`next-phase`** — ensures clean cancellation invariant for `FEAT-0005` reconnect loops.

### Card 4 — Cross-frontend `friendly_name` uniqueness & ID-trimming mismatch (`ProfileStore::save` vs `upsert`)
- **Class:** `new defect` | **Origin:** `plan` + `coder` | **Severity:** `medium`
- **Location:** `perigee_common` + `perigee_ui` (`crates/perigee-common/src/store.rs:153-231, 389-399`, `crates/perigee-ui/src/app.rs:611-646, 705-720`)
- **Impact:** Concrete CLI↔GUI interoperability failure — duplicate names persisted by `perigee-ui` (`DuplicateConnection` twice, `ConfigureConnection` -> Save, or same-named adds) cause `perigee profile edit <id> --host ...` to fail with `DuplicateProfile`; upserting a whitespace-padded ID drops its favorite flag.
- **Fix sketch:** Trim `id`/`friendly_name`/`host_address` in `ProfileStore::upsert`/`save`, disambiguate duplicate `friendly_name`s in `perigee-ui` mutations (and align uniqueness checks between `save` and `upsert`). Blast radius: `crates/perigee-common/src/store.rs`, `crates/perigee-ui/src/app.rs`, `crates/perigee-ui/src/lib.rs`.
- **Recommended disposition:** **`next-phase`** — directly impacts the core CLI↔GUI shared profile contract (`FEAT-0005`).

### Card 5 — `PerigeeApp::init` legacy migration & `init_in_config_dir` / test config-dir isolation gaps
- **Class:** `new defect` | **Origin:** `coder` + `plan` | **Severity:** `medium`
- **Location:** `perigee_ui` (`crates/perigee-ui/src/app.rs:159-177, 300-322, 1410-1418`, `crates/perigee-ui/src/lib.rs:62-75`)
- **Impact:** Concrete config-isolation bug — `PERIGEE_CONFIG_DIR=/tmp/x perigee-ui` silently imports legacy `~/.config/cosmic/...` profiles into `/tmp/x/profiles.json`; `init_in_config_dir` leaves `session_controller` reading the global config dir instead of `dir`; `headless_fixture_runner` does not isolate `PERIGEE_CONFIG_DIR`.
- **Fix sketch:** Skip legacy `cosmic-config` migration when `PERIGEE_CONFIG_DIR` is set; call `app.session_controller.set_config_dir(dir)` in `init_in_config_dir`; isolate `PERIGEE_CONFIG_DIR` in `perigee-ui` test setup. Blast radius: `crates/perigee-ui/src/app.rs`, `crates/perigee-ui/src/lib.rs`.
- **Recommended disposition:** **`next-phase`** — clean config isolation required for safe testing and `[USER] 14H`.

### Card 6 — `ProfileStore::import_json` discards `favorite_ids` and misattributes parse error path
- **Class:** `new defect` | **Origin:** `plan` + `coder` | **Severity:** `low`
- **Location:** `perigee_common` (`crates/perigee-common/src/store.rs:282-359`)
- **Impact:** Concrete runtime polish bug — `export_json` → `import_json` drops favorite flags, and malformed imported JSON reports the local `profiles.json` path in `ProfileStoreError::Parse`.
- **Fix sketch:** Remap and merge `imported_catalog.favorite_ids` across any freshly generated UUIDs, and distinguish import payload parse errors from on-disk store parse errors. Blast radius: `crates/perigee-common/src/store.rs`.
- **Recommended disposition:** **`backlog`** — low-severity non-regression (optional piggyback into `next-phase` since Card 4 already edits `store.rs`).

### Card 7 — Long profile names overflow `CLASS_CONNECTION_CARD` & narrow viewports; layout test misses containment
- **Class:** `test defect` (masking `old bug`) | **Origin:** `pre-existing` + `plan`/`coder` | **Severity:** `low`
- **Location:** `perigee_ui` (`crates/perigee-ui/src/app.rs:1108`, `crates/perigee-ui/src/lib.rs:485-528`)
- **Impact:** Concrete UI overflow for ≥25-char names inside `220 px` max-width portrait cards (and `448 px` narrow viewport); new layout test checks `width > 0.0` only.
- **Fix sketch:** Wrap/elide `friendly_name` in `view_connection_grid()` to fit `192 px` inner card width and assert text-box bounds inside card and viewport width in `test_profile_store_shared_with_cli_and_narrow_viewport_render`. Blast radius: `crates/perigee-ui/src/app.rs`, `crates/perigee-ui/src/lib.rs`.
- **Recommended disposition:** **`backlog`** — pre-existing UI polish defect; non-blocking for CLI↔GUI persistence and superseded longer-term by `FEAT-0004`.

### Card 8 — Loopback host-restart test binds `host_task2` before invoking reconnect
- **Class:** `test defect` | **Origin:** `plan` | **Severity:** `low`
- **Location:** `perigee_cli` (`crates/perigee-cli/tests/loopback.rs:698-766`)
- **Impact:** `synthetic/test-only` — loopback test succeeds on attempt 1 without exercising retry/backoff across host downtime (multi-attempt retry is already tested in `perigee-client` unit tests).
- **Fix sketch:** Start `connect_with_reconnect_using` before binding `host_task2` (spawning `host_task2` once attempt 1 fails / `Reconnecting { attempt: 2 }` is observed). Blast radius: `crates/perigee-cli/tests/loopback.rs`.
- **Recommended disposition:** **`backlog`** — low-severity test-only hardening.

### Card 9 — `test_connect_with_reconnect_respects_max_attempts_and_cancel` stalls ~20 s (`handshake_timeout` does not bound QUIC dial)
- **Class:** `test defect` / `old bug` | **Origin:** `pre-existing` + `coder` | **Severity:** `low`
- **Location:** `perigee_client` (`crates/perigee-client/src/connect.rs:254-260, 767-810`)
- **Impact:** Adds ~20 s to every `cargo test` run (`perigee-client` suite takes `20.09s` vs `<2.1s` for other crates); `--timeout` does not bound QUIC dial on silent/firewalled hosts.
- **Fix sketch:** Share `options.handshake_timeout` deadline across `transport.connect_mtls(...)` and the post-QUIC handshake in `connect_with_channel_manager`. Blast radius: `crates/perigee-client/src/connect.rs`.
- **Recommended disposition:** **`backlog`** — pre-existing timeout behavior and test speed polish (optional piggyback into `next-phase` since Card 3 already edits `connect.rs`).

## Handoff

- **Verdict:** Conditionally met — run Phase 14b fix sprint before `[USER] 14H`; all 6 automated steps (`STEP 14A`–`14F`, `TASK-0194`–`TASK-0200`) passed static/test gates and deferrals (`14C`, `14F`) are ratified.
- **Active Nebulous stage:** `production` (no stage transition executed; `rktb pull` + `rktb audit --strict` clean).
- **Closed `Advances:` items:** None (`BUG-0064`, `BUG-0065`, `BUG-0073`, `TASK-0067`, `TASK-0171`, `FEAT-0005` stay open pending Phase 14b + `[USER] 14G`/`14H`).
- **Filed `next-phase` (`production`, pending):**
  - `BUG-0088` (`high`, `perigee_ui`): prevent `PerigeeApp` from silently overwriting corrupt/future-schema `profiles.json` on next mutation.
  - `BUG-0089` (`high`, `perigee_ui`): validate non-empty `host_address` in `SaveConnectionProfile` so empty modal saves do not wedge `ProfileStore` persistence.
  - `BUG-0090` (`medium`, `perigee_client`): cleanly disconnect `QuicSessionBridge` if `connect_with_reconnect_using` is cancelled mid-handshake.
  - `BUG-0091` (`medium`, `perigee_common`): align `ProfileStore` `save`/`upsert` `friendly_name` uniqueness, ID trimming, and `perigee-ui` duplicate-name mutations.
  - `BUG-0092` (`medium`, `perigee_ui`): fix `PERIGEE_CONFIG_DIR` isolation in `PerigeeApp::init` legacy migration, `init_in_config_dir` `session_controller` binding, and UI tests.
- **Filed `backlog` (pending, low):**
  - `BUG-0093` (`perigee_common`): preserve `favorite_ids` in `ProfileStore::import_json` and distinguish import parse error path.
  - `BUG-0094` (`perigee_ui`): wrap/elide long `friendly_name` in `CLASS_CONNECTION_CARD` and assert text containment in narrow-viewport layout tests.
  - `TASK-0201` (`perigee_cli`): exercise multi-attempt retry recovery in loopback host-restart auto-reconnect test.
  - `BUG-0095` (`perigee_client`): bound QUIC transport connect with `handshake_timeout` (removes ~20 s test stall).
- **Deferred steps to re-split:** None (both `14C` and `14F` already restaged and completed).
- **User actions / decisions:** Execute `[USER] 14G` (crates.io CVE/yank lockfile bump + `arboard` `wayland-data-control` + green CI) and `[USER] 14H` (live COSMIC Wayland verification) once Phase 14b fixes land.
