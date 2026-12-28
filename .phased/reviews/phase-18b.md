# Phase 18b review

Range: `454407f9025a65c01fbfeb269316e98aa8f670b0..ebe62fd99dce7280bd510d8490fed8f8b5180795`

## Independent pass

### Traced files & checks
- Read every diff hunk across all 23 changed non-plan/non-tracker/non-docs files in `454407f..ebe62fd`: `.github/workflows/ci.yml`, `.rocket/components/docs_and_scripts.toml`, `Cargo.toml`, `clippy.toml`, `README.md`, all 10 `crates/*/Cargo.toml`, `crates/perigee-common/src/store.rs`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/encoder_mf.rs`, `crates/perigee-host/src/host.rs`, `crates/perigee-net/tests/quic_tests.rs`, `crates/perigee-protocol/tests/wire_tests.rs`, `crates/perigee-snapshots/src/linux.rs`, and `crates/perigee-tui/src/ui.rs`.
- Verified Linux local gates: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --all-targets --locked` all exit `0`.
- Audited non-Linux `#[cfg(...)]` blocks (`daemon.rs`, `host.rs`, `decode.rs`, `backends/macos.rs`, `backends/windows.rs`, `encoder_mf.rs`, `decode_mf.rs`, `windows_service.rs`, `socket.rs`, `snapshots/{windows,macos}.rs`), workspace manifest dependency usage, and sensitive-data hygiene (none found).

### Findings

1. **`crates/perigee-host/src/daemon.rs:335-356` (exposed by `.github/workflows/ci.yml:129-131`) — macOS Clippy build failure (`unused_assignments`)**
   - **Class:** `regression`
   - **Trigger:** Running `cargo clippy --workspace --all-targets --locked -- -D warnings` on macOS (or any OS where `not(any(target_os = "linux", target_os = "windows"))`), newly enabled for `runner.os != 'Linux'` in `.github/workflows/ci.yml:129-131`.
   - **Effect:** In `HostSessionEngine::with_session_options`, the `HostCodec::Av1 | HostCodec::H264` arm assigns `encoder_config.codec = ...` at `daemon.rs:335-339` before the `#[cfg(not(any(target_os = "linux", target_os = "windows")))]` branch unconditionally executes `anyhow::bail!(...)` without reading `encoder_config`. Under `-D warnings`, `perigee-host` (`lib` and `lib test`) fails to compile on macOS CI with `error: value assigned to encoder_config is never read` (`unused_assignments`). Because `perigee-host` failed to compile, downstream `perigee-host` (bin) and `perigee-cli` Clippy checks on macOS were also blocked from completing.

2. **`crates/perigee-common/Cargo.toml:16` (siblings: `crates/perigee-cli/Cargo.toml:27`, `crates/perigee-tui/Cargo.toml:20`, `crates/perigee-snapshots/Cargo.toml:13`) — Unused Cargo dependencies**
   - **Class:** `old bug`
   - **Trigger:** Building the workspace under Cargo with `cargo::unused_dependencies` enabled (default warning in newer Cargo toolchains, observed in the macOS CI log).
   - **Effect:** `crates/perigee-common/Cargo.toml:16` declares `zeroize = { workspace = true }` with zero references in `crates/perigee-common/src/`, emitting `warning: unused dependency 'zeroize'`. Sibling manifests have the same defect: `crates/perigee-cli/Cargo.toml:27` and `crates/perigee-tui/Cargo.toml:20` declare `tracing = { workspace = true }` with zero direct `tracing::` usage (`perigee-cli/src/main.rs` only uses `tracing_subscriber`), and `crates/perigee-snapshots/Cargo.toml:13` declares `tracing.workspace = true` unconditionally even though `crates/perigee-snapshots/src/windows.rs` does not reference `tracing` (only `linux.rs` and `macos.rs` do).

3. **`crates/perigee-tui/src/ui.rs:220` & `crates/perigee-tui/src/ui.rs:299-369` — Wide `Connection Details` clips `Local Node Key:` across heights `20..=24` (`inner.height = 9..=13`)**
   - **Class:** `new defect`
   - **Trigger:** Rendering wide layout (`width = 84`, `Connection Details` inner width `44`) at terminal heights `20..=21` (`inner.height = 9..=10`) with a pinned host (even with short profile name/host: `Name` 1 + `Host` 1 + `Group` 1 + `Trust` 3 + `Auto-Reconnect/VPN` 1 + blank 1 + `Local Node Key` 3 = 11 wrapped rows), or heights `20..=24` (`inner.height = 9..=13`, including standard `84x24` terminals) with long profile name/host (up to 14 wrapped rows).
   - **Effect:** `let compact = inner.height <= 8;` switches to the unwrapped-header + full 64-hex wrapped layout as soon as `area.height >= 20` (`inner.height >= 9`), overflowing the pane and clipping `Local Node Key:` (and at `84x20` with long name/host, even `Auto-Reconnect`/`VPN` or part of `Trust`) off the bottom of `Connection Details`.
   - **Test gap:** `test_ui_narrow_and_wide_minimum_viewports_show_all_detail_fields` (`ui.rs:1115-1197`) only asserts `(84, 18)` (compact) and `(120, 36)` (tall), missing the boundary heights `20..=24` at `width = 84`.

4. **`crates/perigee-tui/src/ui.rs:559-566`, `672-679`, `737-757`, `799-806` — Modal word-wrap error budget overrun & unclamped `Pinned Hosts` labels**
   - **Class:** `new defect` (modal error budget) / `old bug` (`Pinned Hosts` label clamping)
   - **Trigger:**
     - (a) A multi-word `[ERR]` string near `err_budget = err_rows * inner_width - 6` in `render_profile_form_modal`, `render_pair_form_modal`, or `render_trust_manager_modal` is rendered with `Paragraph::wrap(Wrap { trim: false })` (word-boundary wrapping), not character wrapping, so it can consume `err_rows + 1` rows and clip either the error tail (`TrustManager` `pin_inner_height = 4` leaves only 2 rows) or the bottom key-hint row (`ProfileForm` / `PairForm`).
     - (b) In `render_trust_manager_modal` (`ui.rs:737-757`), `display_key` shortens to `short_hex(&key_hex, 16)` when `full_len > list_inner_width`, but `entry.label` is never clamped; a long host label (>35 chars at `60x18`, `list_inner_width = 56`) pushes `display_key` completely off the right edge of `Pinned Hosts`.

### Not checked
- Native macOS (`macos-latest`) and Windows (`windows-latest`) compilation, Clippy, and runtime tests were not executed locally (host is Linux `x86_64`); non-Linux paths were audited by static source inspection and the user-provided macOS CI failure snippet.
- Live hardware GUI/Wayland/DXGI/Media Foundation/SendInput and interactive TTY sessions were not run.
- `perigee-host` daemon smoke test (`PERIGEE_SMOKE_TEST=1`) was not executed.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step & interface compliance (`STEPPED_IMPLEMENTATION_PLAN.md`, `.phased/interfaces/phase-18b.md`)
- **STEP 18BA (`87736cc`):** Met. `MfKeyframePipelineState::should_force_keyframe_on_input`, `win_mf::encode_on_worker` call site, and unit test match `§1.1`–`§1.2`.
- **STEP 18BB (`e5772d0`):** Implemented per locked `§2.1`–`§2.3`, but `§2.2` contained a plan-level row-budget miscalculation (`inner.height <= 8` covers `84x18..19`, not `84x18..21`, leaving `84x20..24` clipping `Local Node Key:` — Finding 3), and modal error/label clamping has edge-case word-wrap / long-label clipping (Finding 4).
- **STEP 18BC (`76c0589`):** Met. All 4 non-test `.unwrap()`/`.expect()`/`.expect_err()` call sites eliminated (`store.rs`, `host.rs`, `worker.rs`, `linux.rs`) with unit tests matching `§3.1`.
- **STEP 18BD (`935f245`):** Met. Unused `perigee-cli` removed from root `[workspace.dependencies]`, `[workspace.lints.clippy]` (`unwrap_used`/`expect_used = "deny"`), `clippy.toml` (`allow-*-in-tests = true`), `[lints] workspace = true` on all 10 member crates, `quic_tests.rs` & `wire_tests.rs` integration helpers updated per `§3.2` contingency, `Cargo.lock` untouched, and `clippy.toml` added to `.rocket/components/docs_and_scripts.toml`.
- **STEP 18BE (`93476e8`):** Implemented per `§4.1`, but enabling `cargo clippy --workspace --all-targets --locked -- -D warnings` on `macos-latest` immediately exposed Finding 1 (`daemon.rs:335` `unused_assignments` compile error) and Finding 2 (`perigee-common/Cargo.toml:16` `cargo::unused_dependencies` warning).
- **STEP 18BF (`008c105`):** Met. `README.md` Status table and Roadmap entries updated per `§4.2`.
- **`[USER] 18BG`:** Blocked at item 2 (green CI) by the `macos-latest` Clippy failure (Finding 1); live hardware checks and `v0.1.0-rc1` cut (`TASK-0233`) remain pending.
- **Deferrals / Amendments / Unrequested changes:** None. All commits stayed within `ALLOWED_FILES` with `Cargo.lock` unchanged.

### Rocket Bench hierarchy check
- `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with **zero `[ERROR]`** findings and **zero `[WARN] HierarchyDrift`** warnings.

### Nebulous lifecycle stage check
- `neb stage --json`: `active_phase = "production"` (73/99 completed), matching `STEPPED_IMPLEMENTATION_PLAN.md` (`**Nebulous stage:** production`).
- `git tag --list`: still shows only legacy `v0.0.3-rc1` (`TASK-0233` pending).
- **Stage transition verdict:** Stay in `production`. Exit criteria for `production -> post_production` (green cross-platform CI, live Windows/Linux hardware verification in `[USER] 18BG`, and `v0.1.0-rc1` cut) are not yet met.

### Independent finding origins & duplicate check (`neb list --json`)
1. **Finding 1 (`daemon.rs:335-356` macOS `unused_assignments`):** Origin = `plan` + `pre-existing` (`STEP 18BE` enabled macOS Clippy `-D warnings` without auditing non-Linux `#[cfg]` arms in `daemon.rs`). No duplicate in `neb`.
2. **Finding 2 (`perigee-common/Cargo.toml:16` + siblings unused deps):** Origin = `pre-existing`. No duplicate in `neb` (`TASK-0232` only covered root `[workspace.dependencies]`).
3. **Finding 3 (`ui.rs:220,299-369` wide `Connection Details` clips at `84x20..24`):** Origin = `plan` (`.phased/interfaces/phase-18b.md` `§2.2` miscalculated `inner.height <= 8` as covering `84x18..21`, when `inner.height = area.height - 11` gives `9..10` at `84x20..21` and `13` at `84x24`). Covered by existing open `BUG-0120` (do **not** close `BUG-0120` yet).
4. **Finding 4 (`ui.rs:559-566,672-679,737-757,799-806` modal word-wrap error budget & unclamped `Pinned Hosts` label):** Origin = `coder` (modal error budget) + `pre-existing` (unclamped `entry.label`). No duplicate in `neb`.

## Finding Triage Cards

### Card 1 — macOS Clippy build failure (`unused_assignments` in `perigee-host/src/daemon.rs`)
- **Class:** `regression`
- **Origin:** `plan` / `pre-existing`
- **Location:** `perigee_host` — `crates/perigee-host/src/daemon.rs:335-356` (triggered by `.github/workflows/ci.yml:129-131`)
- **Impact:** Hard macOS CI failure (exit 101) blocking green CI, downstream macOS Clippy on `perigee-host` (bin) and `perigee-cli`, `[USER] 18BG`, and `v0.1.0-rc1`.
- **Fix sketch:** Move the `#[cfg(not(any(target_os = "linux", target_os = "windows")))]` `bail!` before `encoder_config.codec = ...` (or gate the assignment under `#[cfg(any(target_os = "linux", target_os = "windows"))]`). Blast radius: 1 file (`crates/perigee-host/src/daemon.rs`).
- **Recommended disposition:** `[next-phase]` (`high`, scope `perigee_host`) — immediate CI blocker.

### Card 2 — Unused Cargo manifest dependencies (`cargo::unused_dependencies`)
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_common` (`crates/perigee-common/Cargo.toml:16` `zeroize`), `perigee_cli` (`crates/perigee-cli/Cargo.toml:27` `tracing`), `perigee_tui` (`crates/perigee-tui/Cargo.toml:20` `tracing`), `perigee_snapshots` (`crates/perigee-snapshots/Cargo.toml:13` `tracing` unused on Windows)
- **Impact:** Emits `warning: unused dependency 'zeroize'` on macOS CI (`cargo::unused_dependencies` manifest lint); non-fatal today but noisy and will fail if manifest warnings are ever denied.
- **Fix sketch:** Remove unused `zeroize` from `perigee-common`, unused `tracing` from `perigee-cli` and `perigee-tui`, gate `tracing` in `perigee-snapshots` to `cfg(not(target_os = "windows"))`, and refresh `Cargo.lock` (`--locked` re-verified afterwards). Blast radius: 4 member `Cargo.toml` files + `Cargo.lock`.
- **Recommended disposition:** `[next-phase]` (`low`, scope `perigee_common`) — directly surfaced in the macOS CI log and quick to clear alongside Card 1 (alternative: `[backlog]` if keeping `Cargo.lock` frozen until `post_production`).

### Card 3 — Wide `Connection Details` clips `Local Node Key:` at `84x20..24` (`inner.height = 9..13`)
- **Class:** `new defect` / `contract gap` (for `BUG-0120`'s `84x18..21` scope)
- **Origin:** `plan`
- **Location:** `perigee_tui` (scope `perigee_cli`) — `crates/perigee-tui/src/ui.rs:220,299-369`
- **Impact:** Concrete runtime UI clipping on wide terminals at heights `20..=24` (including standard `84x24` and `BUG-0120`'s `84x20..21`): `Local Node Key:` is pushed off the bottom of `Connection Details` when viewing a pinned profile.
- **Fix sketch:** Raise compact threshold or compute required wrapped rows dynamically against `inner.height` (e.g., compact when wrapped content exceeds `inner.height`, or `inner.height <= 13`), and add `(84, 20)` and `(84, 24)` assertions to `test_ui_narrow_and_wide_minimum_viewports_show_all_detail_fields`. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** `[next-phase]` via **keeping existing `BUG-0120` open** (no duplicate item filed) — `BUG-0120` already targets `84x18..21` in `production` and can be closed cleanly once fixed in the Phase 18c fix sub-phase.

### Card 4 — Modal word-wrap `[ERR]` budget overrun & unclamped `Pinned Hosts` labels
- **Class:** `new defect` / `old bug`
- **Origin:** `coder` + `pre-existing`
- **Location:** `perigee_tui` (scope `perigee_cli`) — `crates/perigee-tui/src/ui.rs:559-566,672-679,737-757,799-806`
- **Impact:** Low-frequency UI clipping: long multi-word `[ERR]` messages can wrap onto an extra line and clip the error tail or modal hint; long pinned host labels (>35 chars at `60x18`) push `display_key` off the right edge of `Pinned Hosts`.
- **Fix sketch:** Clamp `entry.label` in `render_trust_manager_modal` to preserve `short_hex(&key_hex, 16)`, and reserve word-wrap slack (or clamp `[ERR]` cleanly to available lines) in modal renderers. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** `[backlog]` (`low`, scope `perigee_cli`) — non-regression polish, keeps the macOS CI / `BUG-0120` fix sub-phase minimal.

## Handoff

- **Verdict:** Needs `Phase 18c` fix sub-phase before `[USER] 18BG` live verification & `v0.1.0-rc1` cut. All 6 automated steps (`18BA`–`18BF`) pass on Linux, but `macos-latest` Clippy CI failed on `daemon.rs:335` (`unused_assignments`) and wide `Connection Details` still clips `Local Node Key:` at `84x20..24`.
- **Active Nebulous stage:** `production` (no transition executed; `production -> post_production` awaits green Linux/Windows/macOS CI, `[USER] 18BG`, and `v0.1.0-rc1`).
- **Closed in this review:** `TASK-0232`, `BUG-0122`.
- **Next-phase items (`production`):**
  - `BUG-0124` (`high`, `perigee_host`): Fix macOS Clippy `unused_assignments` in `crates/perigee-host/src/daemon.rs:335-356` (bail early or gate `encoder_config.codec` under `cfg(any(linux, windows))`) — unblocks `BUG-0119` and `[USER] 18BG`.
  - `BUG-0120` (existing `medium`, `perigee_cli`, kept open): Fix `render_details_wide` compact threshold (`ui.rs:220`) so `84x20..24` (`inner.height = 9..13`) does not clip `Local Node Key:`, and add `(84, 20)` / `(84, 24)` `TestBackend` assertions.
  - `TASK-0240` (`low`, `perigee_common`): Remove unused `zeroize` (`perigee-common`), unused `tracing` (`perigee-cli`, `perigee-tui`), gate `perigee-snapshots` `tracing` to `cfg(not(windows))`, refresh `Cargo.lock`, and re-verify `--locked`.
  - Carry `[USER] 18BG` forward to verify green cross-platform CI (`BUG-0119`), live TUI & Windows↔Linux streaming (`BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0120`, `BUG-0121`, `FEAT-0005`, `FEAT-0010`), and cut `v0.1.0-rc1` (`TASK-0233`).
- **Backlog items (`backlog`):**
  - `BUG-0125` (`low`, `perigee_cli`): Modal word-wrap `[ERR]` budget overrun and unclamped `Pinned Hosts` label in `crates/perigee-tui/src/ui.rs`.
- **Deferred steps to re-split:** None.
- **Open operator decisions:** None.
