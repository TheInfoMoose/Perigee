# Phase 18b Authoritative Interface Reference

**Phase goal:** Close all Phase 18 review findings (`BUG-0118`–`BUG-0122`, `TASK-0232`, `TASK-0233`) — gate pipelined Media Foundation `force_keyframe` during window drain, fix `perigee-tui` viewport clipping & single-line horizontal input windowing (`60x18`, `84x18`, `120x36`), adopt workspace-wide `clippy::unwrap_used`/`expect_used` denial + manifest cleanup, enable Windows & macOS `cargo clippy -- -D warnings` in CI, qualify `README.md` Windows status honestly — ending with `[USER] 18BG` green CI, live Linux/Windows hardware verification, and `v0.1.0-rc1` release cut.
**Scope:** `perigee_host`, `perigee_tui` (child of `perigee_cli`), `perigee_common`, `perigee_snapshots`, workspace manifests (`Cargo.toml`, `clippy.toml`, 10 member `Cargo.toml`), `packaging` (`.github/workflows/ci.yml`), `docs_and_scripts` (`README.md`, `.rocket/components/docs_and_scripts.toml`).

---

## §1 Media Foundation Pipelined Keyframe Gating (`perigee_host`)

### §1.1 `MfKeyframePipelineState::should_force_keyframe_on_input`
In `crates/perigee-host/src/encoder_mf.rs` (cross-platform section, outside `#[cfg(target_os = "windows")]`):
- Add public method on `MfKeyframePipelineState`:
  ```rust
  pub fn should_force_keyframe_on_input(&self, need_keyframe: bool) -> bool
  ```
- Exact contract:
  - Returns `need_keyframe && self.awaiting_keyframe_window.is_none()`.
  - When `need_keyframe` is `false`, returns `false`.
  - When `need_keyframe` is `true` and `self.awaiting_keyframe_window` is `None`, returns `true` (assert `CODECAPI_AVEncVideoForceKeyFrame` once for this requested keyframe).
  - When `need_keyframe` is `true` and `self.awaiting_keyframe_window` is `Some(_)`, returns `false` (do not re-assert `CODECAPI_AVEncVideoForceKeyFrame` on intermediate draining frames while waiting for the already-requested keyframe to emerge from the pipelined MFT).

### §1.2 `win_mf::encode_on_worker` Call-Site Contract
In `crates/perigee-host/src/encoder_mf.rs` (`#[cfg(target_os = "windows")] mod win_mf`):
- Compute `let force_input_keyframe = state.keyframe_pipeline.should_force_keyframe_on_input(need_keyframe);` immediately before calling `ActiveMft::encode_nv12`.
- Pass `force_input_keyframe` (not `need_keyframe`) as the 3rd argument to `ActiveMft::encode_nv12(&nv12, state.config.target_fps, force_input_keyframe)`.
- Preserve passing `need_keyframe` to `state.keyframe_pipeline.on_need_more_input(need_keyframe)` and `state.keyframe_pipeline.on_produced(need_keyframe, is_keyframe)`, and preserve passing `true` on the `MfEncodeOutcomeAction::ReopenOnce` retry (`reopened.encode_nv12(&nv12, state.config.target_fps, true)` where `on_mft_opened(true)` just reset `awaiting_keyframe_window` to `None`).

---

## §2 Perigee TUI Viewport Compaction & Single-Line Input Windowing (`perigee_tui`)

Refines `.phased/interfaces/phase-18.md` §5.1 inside `crates/perigee-tui/src/ui.rs` (public signature `pub fn render(frame: &mut Frame<'_>, app: &TuiApp)` and constants `MIN_TUI_WIDTH = 60`, `MIN_TUI_HEIGHT = 18`, `WIDE_LAYOUT_BREAKPOINT = 84` remain unchanged).

### §2.1 UTF-8 Safe Single-Line Input Windowing
- Every editable single-line field (`Search` when focused or unfocused, and every field rendered via `form_field_line` in `ProfileForm`, `PairForm`, and `TrustManager`) must occupy **strictly 1 terminal row** within its container's inner width (`inner_width: usize`), never wrapping onto a second row even for 64-character Ed25519 hex keys or 80+ character names/queries.
- Compute available value width: `avail_cols = inner_width.saturating_sub(prefix_cols + cursor_cols)`, where `cursor_cols = 1` when active (`"_"`) and `0` when inactive.
- If `value.chars().count() <= avail_cols`, render `value` unchanged.
- If `value.chars().count() > avail_cols`:
  - **Active field (including focused `Search`):** horizontally window around the trailing cursor using ASCII `".."` prefix:
    - When `avail_cols > 2`: `".."` + trailing `avail_cols - 2` characters of `value`, followed by `"_"`.
    - When `avail_cols <= 2`: trailing `avail_cols` characters of `value`, followed by `"_"`.
  - **Inactive field (including unfocused `Search`):** truncate from the right on `char` boundaries:
    - When `avail_cols > 2`: leading `avail_cols - 2` characters of `value` + `".."`.
    - When `avail_cols <= 2`: leading `avail_cols` characters of `value`.
- All slicing MUST operate on Rust `char` counts / boundaries (never byte offsets) so multi-byte UTF-8 input never panics.
- **Security invariant:** `PairForm` `Pairing Secret` passes `form.secret_masked()` (`*` characters) into the single-line windowed renderer; raw secret bytes MUST NEVER appear in any rendered `Span` or buffer.

### §2.2 Narrow (`width < 84`) and Wide (`width >= 84`) Details Panel Compaction
- **Narrow details (`render_details_narrow`, e.g., `60x18` where `details_height = 4`, inner `58x2`):**
  - When a profile is selected and `inner.height <= 2`: render **2 non-wrapping single-line clamped rows**:
    - Row 1: `[PINNED]`/`[UNPINNED]` + `" Auto:"` + `[ON]`/`[OFF]` + `" Key:"` + `short_hex(app.local_node_key_hex(), 12)` (fits within 58 inner columns without clipping `Key:`).
    - Row 2: optional `"[★] "` (when favorite) + single-line clamped `friendly_name` + `" (" + host_address + ")"` (preserving `"[★] "` when favorite).
  - When a profile is selected and `inner.height >= 3`: render 3 single-line clamped rows (Row 1: trust + Auto + Grp; Row 2: fav + name + host; Row 3: `Key: <short_hex>`).
  - When no profile is selected: render 2 lines (`"No connection selected."` and `"Local Key: <short_hex>"`).
- **Wide details (`render_details_wide`, e.g., `84x18` where inner is `44x7`, and `120x36` where inner is `64x25`):**
  - When a profile is selected and `inner.height <= 8` (compact wide mode covering `84x18..21`): omit the blank separator row and render **6 single-line clamped rows** (no wrapping that pushes fields out of the 7-row viewport):
    1. `Name: <clamped_name>` + `" [★]"` (preserving `" [★]"` at the end when favorite)
    2. `Host: <clamped_host>`
    3. `Group: <clamped_group>`
    4. `Trust: [PINNED] <short_hex>` or `Trust: [UNPINNED] P:pair / T:pin` (clamped to `inner.width`)
    5. `Auto-Reconnect: [ON|OFF]  VPN: <clamped_vpn>`
    6. `Local Node Key: <short_hex>` (clamped to `inner.width`)
  - When `inner.height > 8` (e.g., `120x36`): preserve the full wrapped view showing the full 64-char pinned host key (when pinned) and full 64-char `Local Node Key:` with the blank separator row.

### §2.3 Modal Error, Hint & Pinned-List Visibility
- `ProfileForm` (`centered_rect(area, 68, 14)`), `PairForm` (`centered_rect(area, 70, 14)`), and `TrustManager` (`centered_rect(area, 76, 16)`) compute their inner width (`block.inner(modal_area).width as usize`) and pass it to `form_field_line` so every input occupies strictly 1 row.
- `ProfileForm` and `PairForm`: omit superfluous blank spacer lines when `form.error.is_some()` and/or constrain `[ERR] {err}` so both `[ERR]` and the modal keybinding hint line remain visible inside the modal's inner height across `(60, 18)`, `(84, 18)`, and `(120, 36)` even with 64-char Ed25519 hex keys and long error messages.
- `TrustManager`:
  - `Pin Host Key` (`sections[1]`, 4 inner rows): Row 1 = single-line `Target`, Row 2 = single-line `Host Key`, Rows 3–4 = `[ERR] {err}` when `state.error.is_some()` else `"Tab: Focus | Del/D: Remove | Enter: Pin | Esc: Close"` (always visible across `60x18`, `84x18`, `120x36`).
  - `Pinned Hosts` (`sections[0]`): compute available columns from `sections[0].width.saturating_sub(2)` rather than hardcoded `>= 72`; display full 64-char `key_hex` only when `"> [PINNED] ".chars().count() + entry.label.chars().count() + 2 + key_hex.chars().count() <= list_inner_width`, otherwise display `short_hex(&key_hex, 16)`.

---

## §3 Workspace Panic-Safety Lints & Manifest Hygiene (`TASK-0232`)

### §3.1 Production Non-Test `.unwrap()` / `.expect()` / `.expect_err()` Removals
1. `crates/perigee-common/src/store.rs` (`ProfileStore::import_json`): replace `.expect_err(...)` on `serde_json::from_str::<ProfileCatalog>(json)` with an explicit `match` returning `Err(ProfileStoreError::ImportParse { source })` on `Err` (and validating/returning catalog on `Ok`), preserving `ProfileStoreError::ImportParse` for non-array/non-object JSON inputs.
2. `crates/perigee-host/src/host.rs` (`HostOptions::default`): construct `bind_addr` infallibly via `SocketAddr::from(([127, 0, 0, 1], 4433))` (matching `DEFAULT_BIND_ADDR == "127.0.0.1:4433"`).
3. `crates/perigee-host/src/backends/worker.rs` (`read_worker_message`): decode the 37-byte fixed header `[u8; WORKER_RAW_FRAME_HEADER_LEN]` without `.expect()` / `.unwrap()` (using infallible fixed byte-array construction or `.try_into().context(...)?`).
4. `crates/perigee-snapshots/src/linux.rs` (`LinuxSnapshotDriver::create_snapshot`): replace `SystemTime::now().duration_since(UNIX_EPOCH).unwrap()` with `.map_err(|e| SnapshotError::CreationFailed(format!("System clock error: {e}")))?`.

### §3.2 Workspace Manifests, `clippy.toml` & `.rocket/` Registration
- Root `Cargo.toml`:
  - Remove unused `perigee-cli = { path = "crates/perigee-cli", version = "0.1.0" }` from `[workspace.dependencies]` (`Cargo.lock` remains unchanged; `--locked` stays green).
  - Add:
    ```toml
    [workspace.lints.clippy]
    unwrap_used = "deny"
    expect_used = "deny"
    ```
- Root `clippy.toml` (NEW):
  ```toml
  allow-unwrap-in-tests = true
  allow-expect-in-tests = true
  ```
- All 10 member manifests (`crates/perigee-{common,protocol,snapshots,link,net,channels,client,host,cli,tui}/Cargo.toml`): add:
  ```toml
  [lints]
  workspace = true
  ```
- Integration test helper contingency (`crates/perigee-net/tests/quic_tests.rs`, `crates/perigee-protocol/tests/wire_tests.rs`): leave untouched if `clippy.toml` exempts them under `cargo clippy --workspace --all-targets --locked -- -D warnings`; if Clippy flags non-`#[test]` helpers in those files, replace their `.unwrap()`/`.expect()` with `.unwrap_or_else(|e| panic!(...))` (zero `#[allow(...)]` suppressions).
- `.rocket/components/docs_and_scripts.toml`: add `"clippy.toml"` to `files`, keeping `id`, `position`, and zero `HierarchyDrift` intact.

---

## §4 Cross-Platform CI Clippy, Honest README & Operator Gate (`BUG-0119`, `BUG-0122`, `TASK-0233`)

### §4.1 `.github/workflows/ci.yml` (`BUG-0119`)
- In `jobs.build-and-test`:
  - Configure `dtolnay/rust-toolchain@stable` with `components: clippy`.
  - Add a step `Run Cross-Platform Clippy Linter` (`if: runner.os != 'Linux'`) running `cargo clippy --workspace --all-targets --locked -- -D warnings` after `cargo check --workspace --all-targets --locked` and before `cargo test --workspace --all-targets --locked`.
  - Keep `lint-and-fmt` (`ubuntu-latest`) and `security-audit` untouched.

### §4.2 `README.md` (`BUG-0122`)
- Status table (`README.md:37-39`): qualify Windows **Capture**, **Encode / Decode**, and **Input** as `**Works (Linux); CI-tested (Windows)**` with factual wording noting that Windows DXGI / Media Foundation / `SendInput` paths are CI-compiled and unit-tested, pending live Windows hardware verification.
- Roadmap (`README.md:181-182`): qualify Phases 17 & 17b as `(CI-tested; live hardware verification pending)` until `[USER] 18BG` completes.
- Preserve concise, factual tone with zero marketing copy per `documentation-policy.md`.

### §4.3 Cross-Step Invariants & Ownership Boundaries
- `STEP 18BD` depends strictly on `STEP 18BC` (workspace-wide `unwrap_used`/`expect_used = "deny"` requires the 4 production call sites to be removed first).
- `STEP 18BA`, `STEP 18BB`, `STEP 18BC`, `STEP 18BE`, and `STEP 18BF` have no cross-step compile dependencies (`[PRE_GATE] = true`).
- `Cargo.lock` must remain untouched across all Phase 18b steps (`--locked` verified on every step).
- `.rocket/` hierarchy (`parent_id` + matching `kind = "contains"` edges in `.rocket/project.toml`) must pass `rktb --path . audit --strict` with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
- Nebulous lifecycle stage stays `production` during Phase 18b; `production` → `post_production` transition is evaluated only after `[USER] 18BG` passes live Windows/Linux verification and cuts `v0.1.0-rc1`.

---

## §5 Nebulous Traceability

| Nebulous ID | Severity | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :---: | :--- | :--- |
| `BUG-0118` | `high` | `§1.1`, `§1.2` | `STEP 18BA`, `[USER] 18BG` |
| `BUG-0113` | `high` | `§1.1`, `§1.2`, `§4.3` | `STEP 18BA`, `[USER] 18BG` (live Windows verification) |
| `BUG-0114` | `high` | `§4.3` | `[USER] 18BG` (code landed in `STEP 18A`; awaits live Windows verification) |
| `BUG-0119` | `high` | `§4.1` | `STEP 18BE`, `[USER] 18BG` (Windows/macOS CI green run) |
| `BUG-0120` | `medium` | `§2.2` | `STEP 18BB`, `[USER] 18BG` |
| `BUG-0121` | `medium` | `§2.1`, `§2.3` | `STEP 18BB`, `[USER] 18BG` |
| `TASK-0232` | `medium` | `§3.1`, `§3.2` | `STEP 18BC`, `STEP 18BD` |
| `BUG-0122` | `medium` | `§4.2` | `STEP 18BF` |
| `TASK-0233` | `medium` | `§4.3` | `[USER] 18BG` (operator release tag/GitHub Release action) |
| `FEAT-0005` | — | `§2.1`–`§2.3`, `§4.3` | `STEP 18BB`, `[USER] 18BG` (live TUI + reconnect verification) |
| `FEAT-0010` | — | `§1.1`, `§1.2`, `§4.3` | `STEP 18BA`, `[USER] 18BG` (live Windows DXGI/MF/SendInput verification) |
