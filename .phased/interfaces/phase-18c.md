# Phase 18c Authoritative Interface Reference

**Phase goal:** Close all Phase 18b review findings (`BUG-0124`, `BUG-0120`, `TASK-0240`) so `macos-latest` and `windows-latest` `cargo clippy --workspace --all-targets --locked -- -D warnings` pass with zero errors and zero `cargo::unused_dependencies` warnings and `perigee-tui` wide `Connection Details` never clips `Local Node Key:` across `84x18..24`, ending with `[USER] 18CD` cross-platform CI confirmation, live Linux/Windows hardware verification, and `v0.1.0-rc1` release cut.
**Scope:** `perigee_host` (`crates/perigee-host/src/daemon.rs`), `perigee_tui` (child of `perigee_cli`, `crates/perigee-tui/src/ui.rs`), `perigee_common` / `perigee_cli` / `perigee_tui` / `perigee_snapshots` manifests (`crates/*/Cargo.toml`, `Cargo.lock`).

---

## §1 Cross-Platform Stand-In Compressed Encoder Dispatch (`perigee_host`, `BUG-0124`)

### §1.1 `HostSessionEngine::build_standin_compressed_encoder`
In `crates/perigee-host/src/daemon.rs`, replace the inline `HostCodec::Av1 | HostCodec::H264` encoder construction block inside `HostSessionEngine::with_session_options` (`MediaMode::StandIn`) with a call to two mutually exclusive `#[cfg(...)]` private associated functions on `HostSessionEngine`:

- `#[cfg(any(target_os = "linux", target_os = "windows"))]`
  ```rust
  fn build_standin_compressed_encoder(
      mut encoder_config: EncoderConfig,
      codec: HostCodec,
  ) -> Result<Box<dyn VideoEncoder>>
  ```
  - Maps `HostCodec::Av1 => VideoCodec::AV1`, `HostCodec::H264 => VideoCodec::H264`, and rejects `HostCodec::Raw` with `anyhow::bail!(...)`.
  - Assigns `encoder_config.codec` strictly inside this `#[cfg(any(target_os = "linux", target_os = "windows"))]` body.
  - On `#[cfg(target_os = "linux")]`: sets `encoder_config.enable_hardware_accel = false;` and returns `Ok(Box::new(GstreamerVideoEncoder::new(encoder_config)?))`.
  - On `#[cfg(target_os = "windows")]`: returns `Ok(Box::new(crate::encoder_mf::MediaFoundationVideoEncoder::new(encoder_config)?))`.

- `#[cfg(not(any(target_os = "linux", target_os = "windows")))]`
  ```rust
  fn build_standin_compressed_encoder(
      _encoder_config: EncoderConfig,
      codec: HostCodec,
  ) -> Result<Box<dyn VideoEncoder>>
  ```
  - Performs **zero** assignments to `_encoder_config` and has **zero** unreachable statements.
  - Returns `anyhow::bail!("Compressed video encoding ({codec:?}) is only available on Linux (GStreamer) and Windows (Media Foundation); use --codec raw for stand-in sessions on this OS")`.
  - Preserves exact substrings `"Linux (GStreamer)"` and `"Windows (Media Foundation)"` asserted by `test_standin_raw_and_av1_emit_valid_full_frames_across_all_backends`.

- Compile/lint invariant across Linux, Windows, and macOS: zero `unused_assignments`, `unused_variables`, `unreachable_code`, or `dead_code` warnings under `cargo clippy --workspace --all-targets --locked -- -D warnings`.

---

## §2 Wide `Connection Details` Dynamic Wrapped-Row Fit (`perigee_tui`, `BUG-0120`)

Supersedes the hardcoded `inner.height <= 8` threshold from `.phased/interfaces/phase-18b.md §2.2` inside `crates/perigee-tui/src/ui.rs` (public `pub fn render(frame: &mut Frame<'_>, app: &TuiApp)` and constants `MIN_TUI_WIDTH = 60`, `MIN_TUI_HEIGHT = 18`, `WIDE_LAYOUT_BREAKPOINT = 84` remain unchanged).

### §2.1 Conservative Wrapped-Row Estimation (`estimate_wrapped_rows`)
In `crates/perigee-tui/src/ui.rs`, provide a pure, dependency-free helper (no unstable `ratatui` `rendered-line-info` feature required):
```rust
fn estimate_wrapped_rows(lines: &[Line<'_>], width: usize) -> usize
```
- When `width == 0`: returns `usize::MAX` (forces compact mode so zero-width panes never divide by zero or attempt wrapped rendering).
- For each `Line` in `lines`:
  - Sums the full character count / word-boundary wrapped rows of the line's concatenated span text against `width` conservatively matching `ratatui::widgets::Wrap { trim: false }`:
    - An empty line (`""`) contributes `1` row.
    - Non-empty lines simulate word-boundary wrapping across whitespace-separated tokens (a token that does not fit on the remaining columns of a non-empty current row wraps to the next row, and any single token longer than `width` — such as a 64-character Ed25519 hex key at `width = 44` — consumes `ceil(token_cols / width)` rows, accounting for preserved whitespace under `trim: false` so the estimate is never strictly less than the actual rendered row count of `Paragraph::wrap(Wrap { trim: false })`).
- Returns the sum of wrapped rows across all `lines` (using saturating arithmetic).

### §2.2 `render_details_wide` Mode Selection Contract
In `crates/perigee-tui/src/ui.rs` (`render_details_wide`):
- Build the candidate full-mode `Vec<Line<'_>>` (showing full `friendly_name`, `host_address`, `group_name`, full 64-char pinned key when pinned or `" Press P to pair or T to pin"` when unpinned, `Auto-Reconnect` + `VPN`, blank separator line, and full 64-char `Local Node Key:`; or `"No connection selected."`, blank line, and full 64-char `Local Node Key:` when unselected).
- Choose compact mode dynamically:
  ```rust
  let compact = inner.width == 0
      || estimate_wrapped_rows(&full_lines, inner_width) > usize::from(inner.height);
  ```
- **When `compact` is `true`** (e.g., `84x18..21` with pinned profiles, and `84x20..24` with long pinned/unpinned profiles): render the existing 6-row (selected) or 2-row (unselected) non-wrapping single-line clamped layout (`Name: <clamped> [★]`, `Host:`, `Group:`, `Trust: [PINNED|UNPINNED] ...`, `Auto-Reconnect: [ON|OFF]  VPN:`, `Local Node Key: <short_hex>`), guaranteeing zero clipping of `Local Node Key:` or any preceding field.
- **When `compact` is `false`** (e.g., `120x36` for short & long profiles, and `84x24` for short profiles where 11 wrapped rows fit inside `inner.height = 13`): render `Paragraph::new(full_lines).block(block).wrap(Wrap { trim: false })`, displaying full 64-char keys cleanly inside `inner.height`.
- **Preserved narrow behavior:** `render_details_narrow` (`width < 84`, including `60x18`) and all single-line input windowing / modal rules from `.phased/interfaces/phase-18b.md §2.1, §2.3` remain unchanged.

---

## §3 Unused Cargo Manifest Dependencies & Lockfile Refresh (`TASK-0240`)

### §3.1 Member Manifest Changes
1. `crates/perigee-common/Cargo.toml`: remove `zeroize = { workspace = true }` from `[dependencies]`.
2. `crates/perigee-cli/Cargo.toml`: remove `tracing = { workspace = true }` from `[dependencies]` (keep `tracing-subscriber = { workspace = true }`).
3. `crates/perigee-tui/Cargo.toml`: remove `tracing = { workspace = true }` from `[dependencies]` (keep `zeroize = { workspace = true }`).
4. `crates/perigee-snapshots/Cargo.toml`: remove unconditional `tracing.workspace = true` from `[dependencies]` and add:
   ```toml
   [target.'cfg(not(target_os = "windows"))'.dependencies]
   tracing.workspace = true
   ```
   (leaving `thiserror.workspace = true` in `[dependencies]`).

### §3.2 `Cargo.lock` & `--locked` Invariant
- Root `Cargo.toml` is **NOT** modified (`zeroize` remains used by `perigee-net` and `perigee-tui`; `tracing` remains used by `perigee-{channels,client,host,net,snapshots}`).
- Per `AGENTS.md` §2 (explicitly planned manifest-update exception), `STEP 18CC` runs `cargo check --workspace` (without `--locked`) solely to update workspace member dependency edges in `Cargo.lock` (removing `"zeroize"` from `perigee-common` and `"tracing"` from `perigee-cli` and `perigee-tui` without upgrading or altering any third-party crate versions), and then verifies the full `--locked` Base Gate (`cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --all-targets --locked`).

---

## §4 Cross-Step Invariants & Nebulous Traceability

### §4.1 Cross-Step Invariants
- `STEP 18CA`, `STEP 18CB`, and `STEP 18CC` touch disjoint crates/files and have zero cross-step compile dependencies (`[PRE_GATE] = true` for all three).
- `STEP 18CA` and `STEP 18CB` leave `Cargo.lock` untouched; only `STEP 18CC` updates workspace member edges in `Cargo.lock` and re-verifies `--locked`.
- No `.rocket/` manifests are modified; `rktb --path . audit --strict` remains green with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
- Nebulous lifecycle stage stays `production` during Phase 18c; `production` → `post_production` is evaluated only after `[USER] 18CD` confirms green Linux/Windows/macOS CI, completes live Linux/Windows hardware verification, and cuts `v0.1.0-rc1`.

### §4.2 Nebulous Traceability
| Nebulous ID | Severity | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :---: | :--- | :--- |
| `BUG-0124` | `high` | `§1.1` | `STEP 18CA`, `[USER] 18CD` (macOS CI Clippy green run) |
| `BUG-0119` | `high` | `§1.1`, `§4.1` | `STEP 18CA`, `[USER] 18CD` (Windows + macOS CI Clippy green run) |
| `BUG-0120` | `medium` | `§2.1`, `§2.2` | `STEP 18CB`, `[USER] 18CD` (live TUI verification) |
| `TASK-0240` | `low` | `§3.1`, `§3.2` | `STEP 18CC`, `[USER] 18CD` (zero CI unused-dep warnings) |
| `BUG-0113` | `high` | `§4.1` | `[USER] 18CD` (code landed in `18A`/`18BA`; live Windows verification) |
| `BUG-0114` | `high` | `§4.1` | `[USER] 18CD` (code landed in `18A`; live Windows verification) |
| `BUG-0118` | `high` | `§4.1` | `[USER] 18CD` (code landed in `18BA`; live Windows verification) |
| `BUG-0121` | `medium` | `§4.1` | `[USER] 18CD` (code landed in `18BB`; live TUI verification) |
| `TASK-0233` | `medium` | `§4.1` | `[USER] 18CD` (retire `rFerram v0.0.3-rc1` & cut `v0.1.0-rc1`) |
| `FEAT-0005` | — | `§2.1`, `§2.2`, `§4.1` | `STEP 18CB`, `[USER] 18CD` (live TUI + reconnect verification) |
| `FEAT-0010` | — | `§4.1` | `[USER] 18CD` (live Windows DXGI/MF/SendInput verification) |
