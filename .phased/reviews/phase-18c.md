# Phase 18c review

- **Range:** `d571815652f4711bf27634077ec41a0167a81fc0..b8a7a18e56dd2952cd04b25b75736fe3929dfa37`
- **Changed code files:** `Cargo.lock`, `crates/perigee-cli/Cargo.toml`, `crates/perigee-common/Cargo.toml`, `crates/perigee-host/src/daemon.rs`, `crates/perigee-snapshots/Cargo.toml`, `crates/perigee-tui/Cargo.toml`, `crates/perigee-tui/src/ui.rs`
- **Local verification run:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (all passed on Linux).

## Independent pass

1. **`crates/perigee-tui/src/ui.rs:979-986`** — **Class:** `new defect`
   - **Trigger:** Wide viewport with an odd `Connection Details` inner width (`inner_width = 2k + 1`, e.g., terminal `85x24` where the 55% right pane is 47 cols and `inner_width = 45`, `inner_height = 13`) displaying a profile with a long non-whitespace token of double-width Unicode characters (CJK/full-width/emoji), such as `friendly_name = "漢".repeat(45)` (`token_width = 90`), with a pinned short host.
   - **Effect:** `estimate_wrapped_rows` computes extra wrapped rows via `token_width.div_ceil(width).saturating_sub(1)` (`90.div_ceil(45) - 1 = 1`, giving 3 rows for `Name:` and 13 rows total `<= inner_height = 13`), so `render_details_wide` stays in full wrapped mode. Because `ratatui`'s `WordWrapper` cannot split a 2-cell glyph across column 44→45, each wrapped row fits at most 22 double-width glyphs (44 cells), so `Name:` actually takes 4 rows (`"Name:"`, 22, 22, 1) and the pane renders 14 rows into 13 inner rows — clipping the final row of `Local Node Key:`. For general odd widths, the underestimate grows by 1 row per `width` wide chars.

2. **`crates/perigee-tui/src/ui.rs:1327-1358`** — **Class:** `test defect`
   - **Trigger:** `test_estimate_wrapped_rows_and_wide_details_heights_20_to_24` inspects heights `[20, 21, 24]` at width `84` and only asserts `wide_details.contains("Local Node Key:")` (the label on row 9 of 11), without checking the tail of `app.local_node_key_hex()` or the exact compact/full boundary height (`84x22`, `inner_height = 11`).
   - **Effect:** An underestimate of 1–2 wrapped rows at the boundary (`84x22`, or `85x24` with wide glyphs) that clips the wrapped hex rows of `Local Node Key` off the bottom of the pane while keeping `"Local Node Key:"` visible on row 9 would still pass the test.

3. **`crates/perigee-snapshots/Cargo.toml:14-15`** — **Class:** `new defect`
   - **Trigger:** Building `perigee-snapshots` on a non-Linux, non-macOS, non-Windows target (e.g., FreeBSD/NetBSD), where `crates/perigee-snapshots/src/lib.rs:219-226` compiles neither `linux` nor `macos` and falls back to `FallbackSnapshotDriver`.
   - **Effect:** `tracing` is gated by `cfg(not(target_os = "windows"))` instead of `cfg(any(target_os = "linux", target_os = "macos"))`, so `tracing` remains an unused dependency on unsupported non-Windows targets. (No effect on the three supported targets: Linux, Windows, macOS.)

4. **`crates/perigee-tui/src/ui.rs:601-641`** — **Class:** `old bug` (sibling)
   - **Trigger:** Opening the `Confirm Delete` modal (`d`) on a profile with a long `friendly_name` and `host_address` (e.g., the 80-char name + 53-char host already used in `test_ui_renders_narrow_and_wide_viewports_with_long_text_and_all_modals`).
   - **Effect:** `render_confirm_delete_modal` uses a fixed `centered_rect(area, 60, 9)` (`58x7` inner) with `Wrap { trim: false }` and no single-line clamping or height check, so wrapped `Name:` + `Host:` push the `"Enter / Y: Confirm delete | Esc / N: Cancel"` hint past row 7 and clip it.

### Traced with zero findings
- `crates/perigee-host/src/daemon.rs`: Verified `build_standin_compressed_encoder` extraction (`#[cfg(any(target_os = "linux", target_os = "windows"))]` vs `#[cfg(not(any(target_os = "linux", target_os = "windows")))]`) preserves Linux (`enable_hardware_accel = false`, GStreamer), Windows (Media Foundation), and unsupported-OS error semantics while removing the macOS `unused_assignments` warning on `encoder_config.codec`. Checked `test_build_standin_compressed_encoder_rejects_raw_codec` and surrounding `#[cfg(...)]` branches in `daemon.rs`.
- `crates/perigee-cli/Cargo.toml`, `crates/perigee-common/Cargo.toml`, `crates/perigee-tui/Cargo.toml`, `Cargo.lock`: Verified removed dependencies (`tracing` in `perigee-cli`/`perigee-tui`, `zeroize` in `perigee-common`) have zero source references, remaining dependencies are referenced across workspace targets, and `Cargo.lock` matches the manifest edits with zero extraneous churn.
- `crates/perigee-tui/src/ui.rs`: Verified ASCII wrapping in `estimate_wrapped_rows` against `ratatui-widgets 0.3.2` `WordWrapper` (`Wrap { trim: false }`), `No connection selected.` branch behavior, and absence of sensitive data in tests/code.

### Not checked
- Native compilation, Clippy (`-D warnings`), `cargo::unused_dependencies`, and test execution on Windows (`windows-latest`) and macOS (`macos-latest`) — this host is Linux only.
- Live interactive terminal rendering across Linux/Windows terminals and live host↔client capture/input sessions.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step contract verification
- **STEP 18CA (`TASK-0241`, advances `BUG-0124`, `BUG-0119`):** **Met.** `crates/perigee-host/src/daemon.rs` extracts the two mutually exclusive `#[cfg(...)]` `HostSessionEngine::build_standin_compressed_encoder` functions matching `.phased/interfaces/phase-18c.md §1.1`, preserves exact `"Linux (GStreamer)"` and `"Windows (Media Foundation)"` error substrings, and adds `test_build_standin_compressed_encoder_rejects_raw_codec`. Native macOS/Windows Clippy `-D warnings` remains to be confirmed in `[USER] 18CD`.
- **STEP 18CB (`TASK-0242`, advances `BUG-0120`, `FEAT-0005`):** **Met for ASCII/hex targets; narrow wide-glyph defect (Finding 1) & test gap (Finding 2).** `render_details_wide` replaces `inner.height <= 8` with `inner.width == 0 || estimate_wrapped_rows(&full_lines, inner_width) > usize::from(inner.height)` matching `.phased/interfaces/phase-18c.md §2.1–§2.2`. Finding 1 violates §2.1's conservative non-underestimation invariant specifically for long contiguous double-width Unicode tokens on odd `inner_width` because §2.1 itself prescribed `ceil(token_cols / width)`. Finding 2 mirrors the test checklist written in `STEP 18CB`.
- **STEP 18CC (`TASK-0243`, advances `TASK-0240`):** **Met verbatim.** Removed `zeroize` from `perigee-common`, removed `tracing` from `perigee-cli` and `perigee-tui`, moved `tracing.workspace = true` in `perigee-snapshots` under `[target.'cfg(not(target_os = "windows"))'.dependencies]`, refreshed only those 3 workspace edges in `Cargo.lock` (zero third-party version drift), and passed full `--locked` Base Gate.
- **Unrequested changes / scope lapses / deferrals / amendments:** None. All 3 agent steps (`18CA`, `18CB`, `18CC`) passed Orrery validation and were committed cleanly (`98ad6a5`..`b8a7a18`); working tree is clean.

### Independent finding origins
1. Finding 1 (`crates/perigee-tui/src/ui.rs:979-986`, `new defect`): Origin **`plan`** (`.phased/interfaces/phase-18c.md §2.1` explicitly specified `ceil(token_cols / width)` without per-glyph padding on odd widths).
2. Finding 2 (`crates/perigee-tui/src/ui.rs:1327-1358`, `test defect`): Origin **`plan`** (`STEP 18CB` specified `[20, 21, 24]` and label-only `Local Node Key:` checks without boundary `84x22` or local-key hex tail).
3. Finding 3 (`crates/perigee-snapshots/Cargo.toml:14-15`, `new defect`): Origin **`plan`** (`STEP 18CC` and its `[POST_GATE]` required `cfg(not(target_os = "windows"))`).
4. Finding 4 (`crates/perigee-tui/src/ui.rs:601-641`, `old bug`): Origin **`pre-existing`** (untouched in Phase 18c; not duplicated by `BUG-0125`).

### Nebulous lifecycle stage check
- `neb stage --json` reports `active_phase = "production"` (78/104 completed in `production`; 1 in `post_production`; 18 in `backlog`), matching `STEPPED_IMPLEMENTATION_PLAN.md` (`**Nebulous stage:** production`).
- `git tag -l` shows only legacy `v0.0.3-rc1` (no `v0.1.0-rc1` tag yet).
- Per `STEPPED_IMPLEMENTATION_PLAN.md:279-280` and `.phased/interfaces/phase-18c.md §4.1`, the `production` → `post_production` exit criteria require `[USER] 18CD` completion (green Linux/Windows/macOS CI + Clippy, live Linux/Windows TUI & streaming checks, and `v0.1.0-rc1` release cut). **Recommendation:** Stay in `production` until `[USER] 18CD` is signed off (unless the operator confirms `[USER] 18CD` is already done).

### Rocket Bench hierarchy check
- `.rocket/` was not modified in Phase 18c.
- `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift` findings (3 pre-existing `[WARN]` notices for unpushed local features on `perigee_core`, `perigee_snapshots`, `perigee_tui`).

## Finding Triage Cards

### Card 1 — `estimate_wrapped_rows` underestimates double-width Unicode tokens on odd widths
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_tui` (child of `perigee_cli`), `crates/perigee-tui/src/ui.rs:979-986`
- **Impact:** Runtime UI clipping of the bottom `Local Node Key:` row in wide `Connection Details` when an odd inner width (e.g. `85x24`, `inner_width = 45`) displays a long contiguous CJK/full-width/emoji token (`>= 45` wide chars) right at the `inner.height` boundary. No impact on ASCII/Latin profiles or Ed25519 hex keys.
- **Fix sketch:** Replace `token_width.div_ceil(width)` in `estimate_wrapped_rows` with a character/grapheme cell-width step loop that wraps when `col + ch_width > width`. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** **`[backlog]`** (`perigee_cli`, severity `low`) — non-regression wide-glyph edge case; does not block `[USER] 18CD` or `v0.1.0-rc1` and avoids a 4th Phase 18 fix sub-phase.

### Card 2 — Wide `Connection Details` test omits boundary height `84x22` and `Local Node Key` hex tail check
- **Class:** `test defect`
- **Origin:** `plan`
- **Location:** `perigee_tui` (child of `perigee_cli`), `crates/perigee-tui/src/ui.rs:1327-1358`
- **Impact:** `synthetic/test-only` — `test_estimate_wrapped_rows_and_wide_details_heights_20_to_24` only asserts `"Local Node Key:"` (row 9 of 11) and skips `84x22` (`inner.height = 11`), so a 1–2 row clipping bug at the exact compact/full threshold would not be caught.
- **Fix sketch:** Add `height = 22` and assert `wide_details.contains(&local_key[48..])` (and a CJK odd-width case alongside Card 1). Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** **`[backlog]`** (`perigee_cli`, severity `low`) — low-risk test hardening; can be folded into Card 1 when addressed in backlog or dropped if `[USER] 18CD` + existing assertions are deemed sufficient.

### Card 3 — `perigee-snapshots` `tracing` cfg gate broader than compiled platform modules
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_snapshots`, `crates/perigee-snapshots/Cargo.toml:14-15`
- **Impact:** Zero impact on supported OSes (Linux, Windows, macOS). Only emits `cargo::unused_dependencies` on unsupported non-Windows Unix targets (e.g., FreeBSD) where `lib.rs` compiles neither `linux` nor `macos`.
- **Fix sketch:** Narrow `[target.'cfg(not(target_os = "windows"))'.dependencies]` to `[target.'cfg(any(target_os = "linux", target_os = "macos"))'.dependencies]`. Blast radius: 1 file (`crates/perigee-snapshots/Cargo.toml`).
- **Recommended disposition:** **`[drop]`** — matches `STEP 18CC` verbatim and has zero effect on Linux, Windows, or macOS targets.

### Card 4 — `Confirm Delete` modal clips action hint when selected profile has long name/host
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_tui` (child of `perigee_cli`), `crates/perigee-tui/src/ui.rs:601-641`
- **Impact:** Runtime UI clipping of `"Enter / Y: Confirm delete | Esc / N: Cancel"` in the Delete modal whenever the selected profile has a long `friendly_name` and `host_address` (wraps past the 7 inner rows of `centered_rect(area, 60, 9)`).
- **Fix sketch:** Clamp `friendly_name` and `host_address` with `window_single_line` inside `render_confirm_delete_modal`. Blast radius: 1 file (`crates/perigee-tui/src/ui.rs`).
- **Recommended disposition:** **`[backlog]`** (`perigee_cli`, severity `low`) — pre-existing UI polish outside Phase 18c scope; pairs with `BUG-0125` in `backlog`.

## Handoff

- **Verdict:** Pass (0 next-phase blockers; STEPS `18CA`–`18CC` met contracts on `98ad6a5`..`b8a7a18`; Linux `fmt`/`clippy -D warnings`/`test --workspace --locked` green).
- **Active Nebulous stage:** `production` (no transition executed; `production` → `post_production` awaits `[USER] 18CD` CI/hardware sign-off and `v0.1.0-rc1` tag).
- **Closed:** `BUG-0120` (commit `57fa778`).
- **Filed (`next-phase`):** none.
- **Filed (`backlog`, `perigee_cli`, `low`):**
  - `BUG-0126`: `estimate_wrapped_rows` underestimates double-width Unicode tokens on odd widths (`crates/perigee-tui/src/ui.rs:979-986`).
  - `TASK-0244`: Harden wide `Connection Details` test with `84x22` boundary and `Local Node Key` hex tail check (`crates/perigee-tui/src/ui.rs:1327-1358`).
  - `BUG-0127`: `Confirm Delete` modal clips action hint on long profile name/host (`crates/perigee-tui/src/ui.rs:601-641`).
- **Deferred steps to re-split:** none.
- **Operator action (`[USER] 18CD`) before next `phase-plan`:**
  1. Confirm all 5 GitHub Actions CI jobs green on `b8a7a18` (`macos-latest`/`windows-latest` Clippy `-D warnings` + zero `cargo::unused_dependencies` — `BUG-0119`, `BUG-0124`, `TASK-0240`).
  2. Complete live Linux/Windows TUI & Windows↔Linux DXGI/MF/SendInput + Wayland checks (`BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `FEAT-0005`, `FEAT-0010`).
  3. Retire legacy `v0.0.3-rc1` tag/release and cut Perigee `v0.1.0-rc1` via `release.yml` (`TASK-0233`), then close verified `18CD` items and advance `production` → `post_production` in the next `phase-plan` (Phase 19).
