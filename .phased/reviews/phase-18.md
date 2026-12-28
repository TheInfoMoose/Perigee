# Phase 18 review

Range: `13fd9ae2bbe94596fa755ad9d41a9145db18b798..9d48b134db7f07aa08f7e31f5e4cfbcd214c8ed8`

## Independent pass

### Findings

1. **`crates/perigee-host/src/encoder_mf.rs:1425-1470` (`encode_on_worker`) — `new defect`**
   - **Trigger:** On a pipelined Media Foundation encoder MFT (`buffered_in_flight >= 1`), a periodic `keyframe_interval` or `LossReport` sets `need_keyframe = true`. The MFT emits an earlier buffered P-frame (`is_keyframe == false`), so `keyframe_pipeline.on_produced(true, false)` returns `EmitFrame { is_keyframe: false, keep_pending_keyframe: true }` and keeps `state.pending_keyframe = true`.
   - **Effect:** On each subsequent call while draining the pre-keyframe pipeline window, `need_keyframe` remains `true` (via `state.pending_keyframe`) and is passed directly as `force_keyframe` into `ActiveMft::encode_nv12` (`encoder_mf.rs:1443` → `CODECAPI_AVEncVideoForceKeyFrame = 1` at `encoder_mf.rs:1008`). For pipeline depth `D` (up to `MAX_MF_KEYFRAME_PIPELINE_DEPTH = 8`), every single keyframe request forces `D + 1` consecutive keyframes instead of one, causing repeated IDR bitrate spikes. (`encode_nv12` should only assert `CODECAPI_AVEncVideoForceKeyFrame` when `need_keyframe && state.keyframe_pipeline.awaiting_keyframe_window().is_none()`.)

2. **`crates/perigee-tui/src/ui.rs:135-139, 206-285, 287-346` (`render_body`, `render_details_wide`, `render_details_narrow`) — `new defect`**
   - **Trigger:** Rendering the TUI at the documented minimum supported viewport dimensions:
     - Narrow minimum (`60x18`, or any width `< 84` with height `18`): `root` reserves `3 + 3 + 3 = 9` rows for header/search/footer, leaving body height `9` (`< 10`). `render_body` sets `details_height = 4`, leaving `2` inner rows inside `Block::bordered()`, while `render_details_narrow` writes `3` lines (`[PINNED]/Auto/Grp`, `Name (Host)`, `Key: <short_hex>`).
     - Wide minimum (`84x18`, or any width `>= 84` with height `18..=21`): body height is `9` (`7` inner rows) and right pane inner width is `44` cols. With a pinned host selected, `render_details_wide` writes `Name` (1), `Host` (1), `Group` (1), `Trust: [PINNED] <64-hex>` (wraps to 3 lines), `Auto-Reconnect / VPN` (1), blank (1), `Local Node Key: <64-hex>` (wraps to 3 lines) = `11` lines into `7` inner rows.
   - **Effect:** In narrow `60x18`, line 3 (`Key: ...`) is clipped completely. In wide `84x18..21`, `Auto-Reconnect`, `VPN`, and `Local Node Key` clip off the bottom of `Connection Details`.

3. **`crates/perigee-tui/src/ui.rs:107-112, 492-550, 552-665` (`render_search`, `render_pair_form_modal`, `render_trust_manager_modal`) — `new defect`**
   - **Trigger:** Entering a 64-character hex Ed25519 host key (required by `PairForm` and `TrustManager`) or long text in `Search` / modal inputs, especially at `60x18` or when a validation/pairing error is displayed.
   - **Effect:**
     - `TrustManager` pins `form_height = 6` (`4` inner rows inside `pin_block`) and caps modal width at `76` (`72` inner cols even at `120x36`). `> Host Key: <64-hex>_` is `77` chars and always wraps to `2` lines; combined with a wrapped `Target` or multi-line `[ERR]`, the error/hint line clips out of `pin_block` (and at `inner.height < 10`, `form_height = 5` / `3` inner rows clips error/hints unconditionally once a 64-char key is typed).
     - `PairForm` caps modal width at `70` (`68` inner cols, `12` inner rows); `> Host Key Hex: <64-hex>_` (`81` chars) always wraps to `2` lines, and at `60x18` with a wrapped `Target` and SSH pairing error (`[ERR] Pairing failed: ...`), the bottom error/hint lines clip out of the modal.
     - `Search` does not horizontally scroll, so queries exceeding `width - 5` clip the typed tail and `_` cursor.

4. **`crates/perigee-tui/src/ui.rs:742-875` (`test_ui_renders_narrow_and_wide_viewports_with_long_text_and_all_modals`) — `test defect`**
   - **Trigger:** Running the `perigee-tui` layout test suite.
   - **Effect:** Only tests `(60, 18)` and `(120, 36)` (missing the `84x18` wide-breakpoint minimum), never populates a 64-char hex key in `PairForm` or `TrustManager` with an active error banner, and never asserts visibility of clipped detail fields (`Key:`, `Auto-Reconnect`, `VPN`, `Local Node Key`), allowing Findings 2 and 3 to pass undetected.

5. **`crates/perigee-tui/src/runner.rs:73-97, 353-358` (`LiveSessionLauncher::launch`, `run_tui_action_with_launcher`) — `new defect`**
   - **Trigger:** Pressing `Enter` on an unpinned or invalid-address profile in the TUI.
   - **Effect:** `run_tui_action_with_launcher` unconditionally suspends raw mode and leaves the alternate screen via `terminal_guard.suspend_for(...)` *before* `LiveSessionLauncher::launch` validates the target, resolves DNS, and checks `load_client_auth`. Failing on an unpinned host still tears down and re-enters the alternate screen (full-screen flicker), and while `connect(...)` handshakes, the user sees a blank normal terminal (because `tracing_subscriber` is disabled in TUI mode).

6. **`crates/perigee-tui/src/app.rs:412, 425` (`handle_profile_list_key`) — `new defect`**
   - **Trigger:** Pressing `Ctrl+S` or `Ctrl+N` while `ProfileList` is focused.
   - **Effect:** Lines 412 (`s`/`S`) and 425 (`n`/`N`) guard with `if !has_alt` rather than `if no_ctrl_alt`, inconsistent with `f`, `e`, `d`, `p`, `t`, `r`, `q` in the same match block (`Ctrl+S` silently toggles `favorites_only`; `Ctrl+N` opens New Connection while all other Ctrl+letter combos except `Ctrl+C` and `Ctrl+F` are ignored).

7. **`.github/workflows/ci.yml:51-128` (`lint-and-fmt`, `build-and-test`) — `old bug`**
   - **Trigger:** CI runs on pushes/PRs touching Windows (`#[cfg(target_os = "windows")]`) or macOS (`#[cfg(target_os = "macos")]`) code, including Phase 18's `win_mf` edits in `encoder_mf.rs` and `decode_mf.rs`.
   - **Effect:** `lint-and-fmt` runs `cargo clippy --workspace --all-targets --locked -- -D warnings` strictly on `ubuntu-latest`, while `build-and-test` (`ubuntu-latest`, `windows-latest`, `macos-latest`) only runs `cargo check` and `cargo test`. Windows COM/DXGI/Media Foundation code and macOS `objc2` code are never checked by Clippy in CI.

8. **`Cargo.toml:34` & missing `[workspace.lints]` — `old bug`**
   - **Trigger:** Inspecting workspace manifest hygiene.
   - **Effect:** `perigee-cli = { path = "crates/perigee-cli", version = "0.1.0" }` remains declared in `[workspace.dependencies]` with no crate depending on it (note: `ratatui` and `crossterm` are now used by `perigee-tui` as of Phase 18), and `Cargo.toml` omits `[workspace.lints.clippy]` (e.g. denying `unwrap_used` / `expect_used` in production crates outside tests).

9. **`README.md:37-39` — `new defect`**
   - **Trigger:** Reading the updated Phase 18 `Status` table in `README.md`.
   - **Effect:** Lists `Capture`, `Encode / Decode`, and `Input` as `**Works (Linux, Windows)**` without distinguishing that Windows DXGI/MF/SendInput is currently CI-compiled and unit-tested on pure-Rust state machines rather than end-to-end verified on live Windows hardware.

### Traced & Verified Clean
- `crates/perigee-cli/src/lib.rs` & `crates/perigee-cli/src/main.rs`: `perigee` defaults to TUI on interactive TTY unless `PERIGEE_SMOKE_TEST` is set, prints usage on non-TTY, suppresses `tracing_subscriber` stdout/stderr output in TUI mode, and parses `perigee tui [--config-dir DIR]`.
- `crates/perigee-tui/src/terminal.rs`: `TerminalModeGuard` enter/suspend/restore/drop ordering and panic-unwind idempotence verified (`[Enter, Leave, Enter, Leave]` and no double-leave on panic).
- `crates/perigee-tui/src/forms.rs` & `app.rs`: `ZeroizingSecret` masks with `*`, redacts `fmt::Debug`, and zeroizes on `Drop`; `KeyEventKind::Release` filtered at entry; zero Vim (`h/j/k/l`) bindings; `ProfileStore` upsert/edit/delete/favorite persistence and `TrustedKeys` pin/remove behavior checked.
- `crates/perigee-client/src/decode_mf.rs`: `classify_mf_decode_error_with_history` and `win_mf::decode_on_worker` correctly distinguish buffered-keyframe HW failure (`DisableHardwareAndReset`) from direct keyframe failure (`FallbackToSoftware`) and post-success errors (`ResetActive`).
- `crates/perigee-client/src/window.rs`: `ViewerEventLoop` initializes `EventLoop` lazily, invokes `run_app_on_demand`, and drops `self.gpu` in `ViewerApp::exiting` and `finish_viewer_app`.
- Sensitive data scan across all Phase 18 changed files: zero real IPs, hostnames, emails, tokens, or internal paths (all fixtures use RFC 5737 `192.0.2.0/24`, `127.0.0.1`, and `example.com`).
- Local static verification: `cargo clippy --workspace --all-targets --locked -- -D warnings` (Linux) and `cargo test -p perigee-tui --locked` (9/9) exited `0`.

### Not Checked
- Live interactive GUI/hardware execution of `ViewerEventLoop` (multi-session connect → disconnect → reconnect back to TUI on Wayland, X11, Windows, macOS).
- Live Windows hardware DXGI Desktop Duplication capture, COM Media Foundation HW/SW MFT encode→decode roundtrip, and Win32 `SendInput` injection (only Linux build/tests executed locally; `#[cfg(target_os = "windows")]` COM paths cannot be compiled or executed on this Linux host).
- Live interactive TTY rendering and `SIGTERM` handling of `perigee tui` on real terminal emulators (Linux/Windows/macOS).
- Full workspace test run across all 10 crates (only `cargo clippy --workspace --all-targets --locked` and `cargo test -p perigee-tui --locked` were run during this blind pass).
- GitHub Releases page / tags state (outside local working tree; checked in Contract pass if needed).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-Step Verification (`STEP 18A`–`18F` & `[USER] 18G`)
- **`STEP 18A` (`TASK-0225`, commit `3ac13e6`) — Partial / Defect Found:**
  - `decode_mf.rs` (`BUG-0114`): Meets `.phased/interfaces/phase-18.md` §1.2 cleanly (`MfDecoderWorkerDisposition::DisableHardwareAndReset`, `classify_mf_decode_error_with_history`, `saw_keyframe_since_open` tracking in `win_mf::decode_on_worker`, unit test passing).
  - `encoder_mf.rs` (`BUG-0113`): Implements `MfKeyframePipelineState`, `MfEncodeOutcomeAction`, `ReopenOnce` HW→SW fallback, and the one-shot reopen guard per §1.1, **but** Independent Pass Finding #1 exposes a defect originating in the §1.1/18A wiring: keeping `state.pending_keyframe = true` while draining `awaiting_keyframe_window` causes `need_keyframe = true` to re-assert `CODECAPI_AVEncVideoForceKeyFrame = 1` on every draining frame (`D + 1` consecutive forced keyframes).
  - Both `BUG-0113` and `BUG-0114` remain **hardware-unverified** on live Windows (CI only tests pure-Rust state machines, no live COM MFT encode→decode roundtrip).
- **`STEP 18B` (`TASK-0226`, commit `02f8cb6`) — Met:** `ViewerEventLoop` matches §2.1 (`new`, `Default`, `is_initialized`, `run_viewer_window`, `run_viewer_window_with_status`, `exiting()` cleanup, root re-export, headless unit test). Multi-session GUI execution remains pending `[USER] 18G`.
- **`STEP 18C` (`TASK-0227`, commit `c23b7f5`) — Met (after `phase-issue` `038e962` / `TASK-0231`):** Deferred once (`f9e4d54`) due to missing `cargo-audit` in container; restaged and completed cleanly with Phosphor Black / CRT Amber theme, `TerminalModeGuard`, `TuiApp`, `KeyEventKind::Release` filter, zero Vim bindings, and clean `cargo audit` / `cargo deny`.
- **`STEP 18D` (`TASK-0228`, commit `ed3d6bf`) — Met (after `18C` restage):** `forms.rs`, `ZeroizingSecret`, `ProfileFormState`, `PairFormState`, `TrustManagerState`, `ModalState`, and `apply_pair_result` match §4.3.
- **`STEP 18E` (`TASK-0229`, commit `c852b90`) — Contract Gaps Found:**
  - Independent Pass Findings #2–#4 violate §5.1 / STEP 18E layout guarantees (`60x18` narrow clips `Key:`, `84x18..21` wide clips `Auto-Reconnect`/`VPN`/`Local Node Key`, 64-char hex keys wrap inside `TrustManager`/`PairForm` and clip errors/hints, `Search` clips cursor tail, and `ui.rs` layout test omits `(84, 18)` and 64-hex+error assertions).
  - Independent Pass Finding #5: `terminal_guard.suspend_for(...)` runs before `load_client_auth` pre-validation inside `LiveSessionLauncher::launch`, causing full-screen terminal flicker on unpinned hosts (originates in §5.2 interface boundary + coder wiring).
- **`STEP 18F` (`TASK-0230`, commit `306d635`) — Met with Doc Overclaim:** `perigee tui`, interactive TTY default, `PERIGEE_SMOKE_TEST` guard, `stderr` tracing suppression, `Cargo.lock` sync, and `.rocket/components/perigee_tui.toml` match §6.1–§6.2. `README.md` was refreshed (resolving the pre-18F stale Phase 16/17 text), **but** Finding #9 overclaims Windows `Capture` / `Encode / Decode` / `Input` as `Works (Linux, Windows)` prior to live hardware verification.
- **`[USER] 18G` — Pending:** Live Windows↔Linux DXGI/MF/SendInput hardware test, live Linux & Windows TUI smoke test, and carried-over live Wayland checks have not been executed yet.

### Deferrals & Amendments
- `18C`, `18D`, `18E` were deferred mid-phase (`f9e4d54`, `fa7580d`, `2cc400f`) due to container missing `cargo-audit`, cleanly resolved via `phase-issue` (`038e962`, `TASK-0231`), and all three subsequently passed and closed (`9277a2b`, `8bdd9a0`, `704618e`). No unresolved deferrals or amendments remain.

### Rocket Bench Hierarchy Check
- Ran `rktb --path /srv/devshare/Perigee audit --strict`: exit `0`, **zero `[ERROR]`**, **zero `[WARN] HierarchyDrift`**. (Only 3 standard `[WARN] Component '...' has unpushed local features and no linked tasks` for `perigee_core`, `perigee_snapshots`, `perigee_tui`; will sync via `rktb pull` post-approval.)

### Nebulous Lifecycle Stage Check
- `neb stage --json`: `active_phase = "production"` (86 total / 67 closed in `production`; 1 in `post_production`; 16 in `backlog`). Matches `STEPPED_IMPLEMENTATION_PLAN.md` (`**Nebulous stage:** production`).
- **Stage transition assessment (`production` → `post_production`): NOT READY — stay in `production`.**
  - Plan exit criteria require Phases 15–18 completed **and user-verified** on Linux and Windows. Windows DXGI/MF/SendInput and multi-session TUI viewer handoff remain hardware-unverified (`[USER] 18G`), `ci.yml` lacks Windows/macOS Clippy coverage, and `encoder_mf.rs` / `perigee-tui` layout defects need a focused `Phase 18b` hardening pass.
- **Git tag / Release check:** `git tag -l` shows only legacy `v0.0.3-rc1` (`rFerram`); no Perigee `v0.1.0-rc1` tag exists yet.
- **Open `Advances:` items:**
  - `BUG-0113` (`pending`, `perigee_host`): Keep open (new multi-keyframe re-assertion defect + pending Windows hardware verification).
  - `BUG-0114` (`pending`, `perigee_client`): Code contract complete, but pending live Windows hardware verification (propose keeping open until `[USER] 18G` hardware test; operator may optionally close now on CI-green).
  - `FEAT-0005` (`open`, `perigee_common`): Keep open (TUI layout/modal clipping fixes + `[USER] 18G` live TUI smoke test pending).
  - `FEAT-0010` (`open`, `perigee_host`): Keep open (Windows hardware verification + Phase 19 WTS Session-0 worker pending).

### Origin Assignment for Independent Findings
1. `encoder_mf.rs` multi-keyframe re-assertion → **`plan`** (§1.1/18A conflated `pending_keyframe` wait state with `encode_nv12` `force_keyframe` flag)
2. `ui.rs` narrow (`60x18`) & wide (`84x18..21`) detail clipping → **`coder`** (partial **`plan`** on narrow `Length(4..=5)`)
3. `ui.rs` 64-char hex key / error clipping in `TrustManager` & `PairForm` + `Search` scroll → **`coder`**
4. `ui.rs` layout test gaps (`84x18`, 64-hex+error, detail field assertions) → **`coder`**
5. `runner.rs` terminal suspend/flicker before unpinned-host pre-validation → **`plan`** + **`coder`**
6. `app.rs` `Ctrl+S` / `Ctrl+N` `!has_alt` guard → **`plan`** (explicitly specified in §4.2; safe under raw mode `IXON` disabled)
7. `.github/workflows/ci.yml` missing Windows/macOS Clippy → **`pre-existing`**
8. `Cargo.toml` unused `perigee-cli` workspace dep + missing `[workspace.lints]` → **`pre-existing`**
9. `README.md` `Works (Linux, Windows)` overclaim before hardware verification → **`coder`** (partial **`plan`**)
10. Legacy `rFerram v0.0.3-rc1` GitHub Release / tag vs missing Perigee `v0.1.0-rc1` → **`pre-existing`** (operational/release gap)

## Finding Triage Cards

### Card 1 — Pipelined MF encoder re-asserts `CODECAPI_AVEncVideoForceKeyFrame` on every draining frame
- **Class:** `new defect` | **Origin:** `plan` | **Severity:** `high`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:1425-1470`)
- **Impact:** Concrete Windows runtime defect — on a pipelined MFT (depth `D`, up to 8), every periodic keyframe or `LossReport` requests `D + 1` consecutive IDR keyframes instead of one, causing repeated bitrate spikes.
- **Fix sketch:** Gate the `force_keyframe` flag passed into `ActiveMft::encode_nv12` on `need_keyframe && state.keyframe_pipeline.awaiting_keyframe_window().is_none()` via a cross-platform helper + unit test. Blast radius: 1 file (`crates/perigee-host/src/encoder_mf.rs`).
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `perigee_host`; keep `BUG-0113` open until live Windows test passes).

### Card 2 — Cross-platform Clippy blind spot in CI (`windows-latest` & `macos-latest`)
- **Class:** `old bug` | **Origin:** `pre-existing` | **Severity:** `high`
- **Location:** `packaging` (`.github/workflows/ci.yml:51-128`)
- **Impact:** Concrete CI coverage gap — all `#[cfg(target_os = "windows")]` COM/DXGI/MF code (including Phase 18 `win_mf` edits) and `#[cfg(target_os = "macos")]` `objc2` code never run `cargo clippy -- -D warnings` in CI.
- **Fix sketch:** Install `clippy` in `build-and-test` and run `cargo clippy --workspace --all-targets --locked -- -D warnings` on `windows-latest` and `macos-latest`, resolving any surfaced OS-gated warnings. Blast radius: `.github/workflows/ci.yml` + any OS-gated warnings in `perigee-host`/`perigee-client`.
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `packaging`).

### Card 3 — `perigee-tui` clips connection details at documented minimum viewports (`60x18` narrow, `84x18..21` wide)
- **Class:** `new defect` | **Origin:** `coder` (partial `plan`) | **Severity:** `medium`
- **Location:** `perigee_tui` (scope `perigee_cli`, `crates/perigee-tui/src/ui.rs:135-139, 206-285, 287-346`)
- **Impact:** Concrete runtime UI clipping — `Key:` line 3 is invisible at `60x18`, and `Auto-Reconnect`, `VPN`, and `Local Node Key` clip off the bottom of `Connection Details` at `84x18..21`.
- **Fix sketch:** Fit narrow `Selected Details` cleanly within its inner rows and compact wide `Connection Details` (e.g. inline shortened key / tighter layout when `area.height < 13`) so all key metadata stays visible at `60x18` and `84x18`. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `perigee_cli`).

### Card 4 — `perigee-tui` 64-char hex keys & modal errors clip in `TrustManager`/`PairForm`, `Search` lacks horizontal scroll, and `ui.rs` test misses coverage
- **Class:** `new defect` / `test defect` | **Origin:** `coder` | **Severity:** `medium`
- **Location:** `perigee_tui` (scope `perigee_cli`, `crates/perigee-tui/src/ui.rs:107-112, 492-665, 742-875`)
- **Impact:** Concrete runtime usability defect — typing/pasting a required 64-char Ed25519 hex key wraps inside `TrustManager` (72 inner cols / 4 inner rows) and `PairForm` (68 inner cols / 12 inner rows), clipping error/hint lines; long `Search` queries clip the cursor tail; `TestBackend` test misses `(84, 18)` and 64-hex+error assertions.
- **Fix sketch:** Horizontally window active single-line inputs (`Search`, `form_field_line`) around the trailing cursor so 64-char hex keys stay on 1 line, ensure error/hint visibility in all modals, and expand `ui.rs` tests to assert `(60, 18)`, `(84, 18)`, `(120, 36)`, 64-hex+error modals, and detail fields. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `perigee_cli`; fix alongside Card 3).

### Card 5 — Unused `perigee-cli` in `[workspace.dependencies]` and missing `[workspace.lints.clippy]` (`unwrap_used`/`expect_used`)
- **Class:** `old bug` | **Origin:** `pre-existing` | **Severity:** `medium`
- **Location:** `perigee_core` (`Cargo.toml:34`, `clippy.toml`, 10 member `Cargo.toml` files)
- **Impact:** Manifest hygiene & panic-safety enforcement gap — `perigee-cli` is unused in `[workspace.dependencies]` (note: `ratatui`/`crossterm` are now used by `perigee-tui`), and production crates lack workspace-level `clippy::unwrap_used` / `clippy::expect_used` denial.
- **Fix sketch:** Remove `perigee-cli` from `[workspace.dependencies]`; add `[workspace.lints.clippy]` (`unwrap_used = "deny"`, `expect_used = "deny"`) + `clippy.toml` (`allow-unwrap-in-tests = true`, `allow-expect-in-tests = true`) + `[lints] workspace = true` across member crates and eliminate any non-test `.unwrap()`/`.expect()`. Blast radius: `Cargo.toml`, `clippy.toml`, 10 member `Cargo.toml` files + any non-test `.unwrap()` call sites.
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `perigee_common` or `packaging`; see Decision Brief for split option).

### Card 6 — `README.md` overstates Windows status as `Works (Linux, Windows)` prior to live hardware verification
- **Class:** `new defect` | **Origin:** `coder` (partial `plan`) | **Severity:** `medium`
- **Location:** `docs` (`README.md:37-39`)
- **Impact:** Misleading capability status — `STEP 18F` refreshed the stale Phase 16/17 roadmap, but marks Windows Capture/Encode/Decode/Input as `Works (Linux, Windows)` before any live Windows DXGI/MF/SendInput hardware run.
- **Fix sketch:** Qualify Windows entries in `README.md:37-39` as CI-compiled/unit-tested (pending live hardware verification) until `[USER] 18G` passes. Blast radius: 1 file (`README.md`).
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `docs`).

### Card 7 — Legacy `rFerram v0.0.3-rc1` GitHub Release / tag still active; no Perigee `v0.1.0-rc1` release cut
- **Class:** `contract gap` (release hygiene) | **Origin:** `pre-existing` | **Severity:** `medium`
- **Location:** `packaging` (GitHub Releases / git tag `v0.0.3-rc1`, `.github/workflows/release.yml`, `Cargo.toml:17`)
- **Impact:** First-impression / release hygiene gap — the repo sidebar still points to `rFerram v0.0.3-rc1` despite `Cargo.toml` `0.1.0` and ready `release.yml`.
- **Fix sketch:** Delete/retire `rFerram v0.0.3-rc1` release/tag and cut a signed Perigee `v0.1.0-rc1` tag via `.github/workflows/release.yml` once Phase 18b hardening + live Windows hardware test pass. Blast radius: GitHub Release/tag only (operator `[USER]` action).
- **Recommended disposition:** `[next-phase]` (file in `production`, scope `packaging` as an operator release task).

### Card 8 — `perigee-tui` suspends/flashes alternate screen before unpinned-host pre-validation
- **Class:** `new defect` | **Origin:** `plan` + `coder` | **Severity:** `low`
- **Location:** `perigee_tui` (scope `perigee_cli`, `crates/perigee-tui/src/runner.rs:73-97, 353-358`)
- **Impact:** Minor runtime UX flicker — pressing `Enter` on an unpinned host exits raw mode / alternate screen before `load_client_auth` fails, then re-enters/clears the TUI; during `connect()`, normal terminal sits blank.
- **Fix sketch:** Pre-validate target/DNS/`load_client_auth` prior to `terminal_guard.suspend_for(...)` so unpinned hosts fail inline without leaving the alternate screen. Blast radius: 1 file (`crates/perigee-tui/src/runner.rs`).
- **Recommended disposition:** `[backlog]` (route via `--phase backlog`, scope `perigee_cli`).

### Card 9 — `Ctrl+S` / `Ctrl+N` accepted via `!has_alt` guard in `ProfileList`
- **Class:** `new defect` | **Origin:** `plan` | **Severity:** `low`
- **Location:** `perigee_tui` (scope `perigee_cli`, `crates/perigee-tui/src/app.rs:412, 425`)
- **Impact:** Negligible — explicitly specified by locked interface `.phased/interfaces/phase-18.md` §4.2, and `crossterm` raw mode disables `IXON` on Unix so `Ctrl+S` does not stall output.
- **Fix sketch:** None needed. Blast radius: 0 files.
- **Recommended disposition:** `[drop]` (intentional per spec, no runtime hazard).

## Handoff

- **Verdict:** Conditional Pass — `STEP 18A`–`18F` landed & Linux CI/tests green (`rktb audit --strict` clean), but Windows DXGI/MF/SendInput remains **CI-green, hardware-unverified**, CI omits Windows/macOS Clippy, and `encoder_mf.rs` / `perigee-tui` need Phase 18b hardening.
- **Nebulous stage:** `production` (no transition executed; stay in `production` until Phase 18b hardening + live Windows/Linux `[USER] 18G` verification pass).
- **`Advances:` closures:** None (`BUG-0113`, `BUG-0114`, `FEAT-0005`, `FEAT-0010` stay open pending Phase 18b + live hardware verification).
- **Deferred steps to re-split:** None (`18C`–`18E` deferrals were resolved and closed via `TASK-0231`).
- **Next-phase (`production`, `pending`) — Phase 18b scope:**
  - `BUG-0118` (`high`, `perigee_host`): Gate `encode_nv12` `force_keyframe` on `awaiting_keyframe_window().is_none()` in `encoder_mf.rs` so pipelined MFTs do not force `D + 1` consecutive keyframes.
  - `BUG-0119` (`high`, `packaging`): Add `cargo clippy --workspace --all-targets --locked -- -D warnings` to `windows-latest` & `macos-latest` in `.github/workflows/ci.yml` and fix surfaced warnings.
  - `BUG-0120` (`medium`, `perigee_cli`): Fix `perigee-tui` `ui.rs` connection-details clipping at `60x18` narrow and `84x18..21` wide.
  - `BUG-0121` (`medium`, `perigee_cli`): Window single-line inputs (`Search`, `PairForm`, `TrustManager`) so 64-char hex keys & modal errors never clip; expand `ui.rs` `TestBackend` tests (`60x18`, `84x18`, `120x36`).
  - `TASK-0232` (`medium`, `perigee_common`): Remove unused `perigee-cli` from `[workspace.dependencies]` and adopt `[workspace.lints.clippy]` (`unwrap_used`/`expect_used` denied outside tests via `clippy.toml`).
  - `BUG-0122` (`medium`, `docs`): Qualify `README.md` Windows Capture/Encode/Decode/Input status as CI-tested pending live hardware verification.
  - `TASK-0233` (`medium`, `packaging`, `[USER]`): Retire legacy `rFerram v0.0.3-rc1` release/tag and cut Perigee `v0.1.0-rc1` via `release.yml` once Phase 18b + live Windows hardware verification pass.
- **Backlog (`backlog`, `pending`):**
  - `BUG-0123` (`low`, `perigee_cli`): Pre-validate unpinned hosts before `terminal_guard.suspend_for` in `perigee-tui/src/runner.rs` to avoid terminal flash.
- **Operator gate:** Execute live Windows DXGI/MF/SendInput + Linux/Windows TUI smoke test (`[USER] 18G`) and `TASK-0233` before transitioning `production` → `post_production`.
