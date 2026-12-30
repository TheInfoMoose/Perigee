# Phase 19b review

Range: `e7fb607c80eafdb45247d6f78685d64992d22ca1..39195ff3ffdc2b524e847e50baca7e454aed3579`

## Independent pass

Traced all 4 changed code files in full (`crates/perigee-client/src/decode.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/backends/windows_worker.rs`, `crates/perigee-host/src/host.rs`) against `<base>`, checked sibling Win32 desktop/WTS API call sites, verified re-exports and sensitive-data hygiene (none found), and ran `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test -p perigee-client -p perigee-host --all-targets --locked` (60 client + 163 host tests passed; 0 failures).

### Findings

1. **`crates/perigee-host/src/host.rs:990-993, 1090-1117`** (`new defect`):
   - **Trigger:** Inside Windows `HostTool::CaptureWorker`, `consecutive_connect_failures` is reset to `0` immediately upon `WindowsDxgiCapturer::connect_live(*output)` returning `Ok(capturer)` (`host.rs:991`), before any frame is successfully captured. When `capturer.capture_next_frame()` subsequently fails on every iteration (e.g., `Timed out waiting for initial Windows DXGI desktop frame`, fatal `AcquireNextFrame` HRESULT, or repeated `DXGI_ERROR_ACCESS_LOST` recovery failures) while the active console session remains unchanged (`worker_sid == active_sid`) or `query_worker_session_ids()` fails, the `Err(err)` arm (`host.rs:1092-1117`) calls `decide_windows_worker_recovery(worker_sid, active_sid, 0)` (only handling `ExitSessionChanged`), never increments `consecutive_connect_failures`, sleeps 100 ms, and `break`s back to the outer loop where `connect_live` succeeds again and resets the counter to `0`.
   - **Effect:** A worker stuck in a `connect_live -> Ok` / `DisplayLayout` / `capture_next_frame -> Err` loop retries indefinitely without tripping `WINDOWS_WORKER_MAX_CONNECT_RETRIES` or emitting a `WorkerMessage::Frame`. Because `WindowsWorkerCapturer::capture_next_frame` only breaks out of `read_worker_message` on `WorkerMessage::Frame` or pipe `Err` (`crates/perigee-host/src/backends/windows_worker.rs:575-595`), the Session-0 broker remains blocked in `read_worker_message`, starving frame delivery/heartbeat and preventing broker respawn until the console session changes or the host stops.

2. **`crates/perigee-host/src/host.rs:1080-1086, 1121-1126`** (`old bug`):
   - **Trigger:** Inside Windows `HostTool::CaptureWorker`, when the parent closes the stdout pipe, `run_host_tool` returns `Ok("capture-worker: the reader closed the pipe".to_string())` instead of exiting cleanly via `std::process::exit(0)` (unlike lines 962, 970, 1013, 1026, 1053, 1108, and 1133).
   - **Effect:** Both `crates/perigee-host/src/main.rs:51` and `crates/perigee-cli/src/main.rs:83` execute `println!("{}", run_host_tool(&tool)?)` on the already-closed stdout pipe, causing Rust's `println!` macro to panic with `BrokenPipe` on stderr during shutdown/teardown instead of exiting cleanly with status 0.

### Checked with no findings

- `crates/perigee-client/src/decode.rs:9-14`: `#[cfg(not(target_os = "windows"))] use anyhow::bail;` matches all `bail!` call sites (`target_os = "linux"` and `not(any(target_os = "linux", target_os = "windows"))`).
- `crates/perigee-host/src/backends/windows_worker.rs:54-115, 983-1126`: `decide_desktop_sync_action`, `decide_windows_worker_recovery`, `query_worker_session_ids`, and `ThreadDesktopState` / `sync_thread_to_input_desktop` reuse the cached per-thread `HDESK` on unchanged desktop names, close probe handles immediately on `KeepExisting`, call `SetThreadDesktop` before updating TLS on `SwitchAndReplace` so failures preserve prior state and successes detach the old handle prior to `CloseDesktop`, and restore `initial_desktop` on thread drop. All `unsafe` Win32 calls carry valid `// SAFETY:` comments.
- `crates/perigee-host/src/backends/windows_worker.rs:1496-1718`: New unit tests exercise `decide_desktop_sync_action`, `decide_windows_worker_recovery` boundaries, and the real blocking `WindowsWorkerCapturer::capture_next_frame` pipe-EOF recovery path on session switch; no prior assertions were weakened or removed.
- `crates/perigee-host/src/backends/mod.rs:134-143`: All new public items from `windows_worker` are cleanly re-exported.

### Not checked

- Local Windows compilation/clippy and live Windows runtime execution of `#[cfg(target_os = "windows")]` FFI (`sync_thread_to_input_desktop`, `query_worker_session_ids`, `HostTool::CaptureWorker`, `Win32WtsSpawner`); the operator reported cross-platform CI passed for all builds, and live Windows WTS validation has not yet been executed on hardware.
- Workspace crates outside `perigee-client` and `perigee-host` tests (though workspace-wide `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` passed).

<!-- SEALED: Independent pass locked -->

## Contract pass

Inspected `STEPPED_IMPLEMENTATION_PLAN.md` (`## Phase 19b`, `### Future phases`, header), `.phased/interfaces/phase-19b.md`, `USER_STEPS.md` (`[USER] 19BD`), `.orrery/phase.toml`, `.phased/deferred/`, `git log e7fb607..HEAD`, and read-only `neb stage --json` + `neb list --json`.

### Step-by-step contract verification

- **`STEP 19BA` (`TASK-0252`, `f7388ca`) — MET:** Split `use anyhow::{Result, bail};` in `crates/perigee-client/src/decode.rs` into unconditional `use anyhow::Result;` and `#[cfg(not(target_os = "windows"))] use anyhow::bail;` per `.phased/interfaces/phase-19b.md` §1.1. Scope lock respected; existing decoder unit tests pass; cross-platform CI passed on all targets (`ubuntu-latest`, `windows-latest`, `macos-latest`).
- **`STEP 19BB` (`TASK-0253`, `4304a23`) — MET:** Implemented `DesktopSyncAction`, `decide_desktop_sync_action`, `WINDOWS_WORKER_MAX_CONNECT_RETRIES = 20`, `WindowsWorkerRecoveryAction`, `decide_windows_worker_recovery`, thread-local `ThreadDesktopState` / `sync_thread_to_input_desktop`, `query_worker_session_ids`, `backends/mod.rs` re-exports, and all 3 contract unit tests per `.phased/interfaces/phase-19b.md` §2.1, §2.2, §3.1, §3.2, §3.3. Scope lock and forbidden-scope constraints (`Win32WtsSpawner::spawn_worker`, `is_live_display()`, `Cargo.toml`/`Cargo.lock`) strictly respected.
- **`STEP 19BC` (`TASK-0254`, `8222786`) — MET:** Wired `consecutive_connect_failures`, `query_worker_session_ids()`, `decide_windows_worker_recovery(...)`, clean `drop(stdout); std::process::exit(0)` on `ExitSessionChanged`/`ExitRetryLimitExceeded`/session-query retry cap, immediate `ExitSessionChanged` check on `capture_next_frame()` `Err`, and removed the redundant pre-`break` `sync_thread_to_input_desktop()` call per `.phased/interfaces/phase-19b.md` §2.3 & §3.4. Scope lock respected.
- **Deferrals / Amendments:** None in Phase 19b.
- **Unrequested changes / Validator deviations:** None. Zero `Cargo.toml`, `Cargo.lock`, or `.rocket/` changes.

### Independent finding origin attribution

- **F1** (`crates/perigee-host/src/host.rs:990-993, 1090-1117` — unbounded `connect_live -> Ok` / `capture_next_frame -> Err` reconnect cycle): **Origin: `plan`**. `.phased/interfaces/phase-19b.md` §3.4 explicitly specified resetting `consecutive_connect_failures = 0` on `connect_live -> Ok` and passing `0` to `decide_windows_worker_recovery(worker_sid, active_sid, 0)` on `capture_next_frame -> Err`; retained intact per review rules (never withdrawn because the plan asked for it).
- **F2** (`crates/perigee-host/src/host.rs:1080-1086, 1121-1126` — `return Ok(...)` on closed stdout pipe causing `println!` `BrokenPipe` panic in `main()`): **Origin: `pre-existing`** (introduced in Phase 19a, unchanged in Phase 19b).

### Nebulous lifecycle stage & Rocket Bench check

- **Nebulous stage:** `active_phase = "production"` (`pre_production`: 257/257, `production`: 88/116, `post_production`: 0/1, `backlog`: 0/23), matching plan header `**Nebulous stage:** production` and `.phased/interfaces/phase-19b.md` §4. Latest git tag is legacy `v0.0.3-rc1`; `TASK-0233` (`v0.1.0-rc1`) and `production -> post_production` remain explicitly deferred until `FEAT-0008` (headless/client scaling). **No stage transition proposed.**
- **Rocket Bench (`.rocket/`):** Unchanged in Phase 19b (`git diff --name-status e7fb607..HEAD`).

### Duplicate check (`neb list --json`)

- Checked all 28 open/pending `production` items, 1 `post_production` item, and 23 `backlog` items: neither F1 nor F2 duplicates an existing item.

## Finding Triage Cards

### F1 — Unbounded `connect_live -> Ok` / `capture_next_frame -> Err` reconnect loop in Windows `HostTool::CaptureWorker`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/host.rs:990-993, 1090-1117`)
- **Impact:** Concrete runtime hang in an edge case within the active console session: if `WindowsDxgiCapturer::connect_live` succeeds repeatedly while `capture_next_frame` fails before delivering any frame (e.g., monitor asleep/DPMS-off initial-frame timeout or persistent fatal `AcquireNextFrame` HRESULT) and the active WTS session has not changed (or `query_worker_session_ids()` fails), `consecutive_connect_failures` resets to `0` on `connect_live -> Ok` and is never incremented on `capture_next_frame -> Err`, so the worker loops indefinitely while `WindowsWorkerCapturer` stays blocked in `read_worker_message`. Does **not** affect Fast User Switching / console detach (`ExitSessionChanged` already exits immediately) or `connect_live` failure retries.
- **Fix sketch:** Reset `consecutive_connect_failures = 0` only after `capturer.capture_next_frame()` succeeds at least once, and on pre-first-frame `capture_next_frame` errors increment `consecutive_connect_failures` and consult `decide_windows_worker_recovery(worker_sid, active_sid, consecutive_connect_failures)` (exiting cleanly on `ExitRetryLimitExceeded` as well as `ExitSessionChanged`). Blast radius: 1 file (`crates/perigee-host/src/host.rs`).
- **Recommended disposition:** **`[backlog]`** (`medium`, scope `perigee_host`) — edge-case hardening non-blocking for `[USER] 19BD` interactive/WTS service verification; avoids a second fix sub-phase after Phase 19b.

### F2 — Closed stdout pipe in Windows `HostTool::CaptureWorker` returns `Ok(...)` into `main()` `println!`, causing `BrokenPipe` panic on stderr
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_host` (`crates/perigee-host/src/host.rs:1080-1086, 1121-1126`)
- **Impact:** Low runtime noise during teardown: if the parent closes the worker's stdout pipe before stdin EOF arrives, returning `Ok("capture-worker: the reader closed the pipe")` causes `crates/perigee-host/src/main.rs:51` / `crates/perigee-cli/src/main.rs:83` to `println!` to the closed stdout pipe and panic with `BrokenPipe` on stderr rather than exiting cleanly with code `0` like all other worker exit paths.
- **Fix sketch:** Replace both `return Ok("capture-worker: the reader closed the pipe".to_string());` branches with `drop(capturer); drop(stdout); std::process::exit(0);` (matching lines 962, 970, 1013, 1026, 1053, 1108, 1133). Blast radius: 1 file (`crates/perigee-host/src/host.rs`).
- **Recommended disposition:** **`[backlog]`** (`low`, scope `perigee_host`) — pre-existing teardown polish, non-blocking.

## Handoff

- **Verdict:** PASS (0 next-phase blockers; `STEP 19BA`–`19BC` met contracts on `e7fb607..39195ff`; local `fmt`/`clippy -D warnings`/`perigee-client` + `perigee-host` tests and cross-platform CI green across all builds).
- **Active Nebulous stage:** `production` (no stage transition; `TASK-0233` `v0.1.0-rc1` cut and `production` → `post_production` remain deferred until `FEAT-0008`).
- **Closed (CI-verified):** `BUG-0128` (`f7388ca`), `BUG-0124` (`39195ff`), `BUG-0119` (`39195ff`), `TASK-0240` (`39195ff`), `TASK-0175` (`f7388ca`).
- **Next-phase (`production`, `pending`):** none.
- **Backlog (`backlog`, `pending`, `perigee_host`):**
  - `BUG-0132` (`medium`): Bound Windows `capture-worker` `connect_live`-Ok / `capture_next_frame`-Err reconnect loop (`crates/perigee-host/src/host.rs:990-993,1090-1117`).
  - `BUG-0133` (`low`): Exit cleanly via `std::process::exit(0)` on closed stdout pipe in Windows `capture-worker` (`crates/perigee-host/src/host.rs:1080-1086,1121-1126`).
- **Held open (pending `[USER] 19BD` Steps 3–6 live Windows/Linux hardware checks):** `BUG-0129`, `BUG-0130`, `BUG-0076`, `FEAT-0010`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `FEAT-0005`, `FEAT-0006`.
- **Deferred steps to re-split:** none.
- **Decisions for user:** none (complete `[USER] 19BD` Steps 3–6 live hardware verification when ready, or plan next `production` feature phase in a fresh `Neon High` session).
