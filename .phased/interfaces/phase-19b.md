# Phase 19b Authoritative Interface Reference

**Phase goal:** Close all 3 high-severity Phase 19a review blockers (`BUG-0128`, `BUG-0129`, `BUG-0130`) so cross-platform CI (`ubuntu-latest`, `windows-latest`, `macos-latest` Clippy `-D warnings`) passes cleanly and live Windows WTS `follow-seat` sessions run without Win32 `HDESK` handle leaks or Fast User Switching / console-disconnect hangs, then gate live cross-OS CI and hardware verification on `[USER] 19BD` (carrying `[USER] 19AF`).
**Scope:** `perigee_client` (`crates/perigee-client/src/decode.rs`) and `perigee_host` (`crates/perigee-host/src/backends/windows_worker.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/host.rs`). Zero `Cargo.toml`, `Cargo.lock`, or `.rocket/` changes.

---

## §1 Windows Clippy `unused_imports` Fix (`perigee_client`, `BUG-0128`, `TASK-0175`)

### §1.1 Conditional `anyhow::bail` Import (`crates/perigee-client/src/decode.rs`)
- Split line 11 (`use anyhow::{Result, bail};`) into:
  - `use anyhow::Result;` (unconditional across all OSes).
  - `#[cfg(not(target_os = "windows"))] use anyhow::bail;` (all `bail!` invocations in `decode.rs` sit under `#[cfg(target_os = "linux")]` or `#[cfg(not(any(target_os = "linux", target_os = "windows")))]`).
- No public type, trait, or method signature changes in `crates/perigee-client/src/decode.rs`.

---

## §2 Thread-Local Win32 `HDESK` Caching & Desktop Sync Contract (`perigee_host`, `BUG-0129`, `BUG-0076`, `FEAT-0010`)

### §2.1 Cross-Platform Desktop-Sync Decision Surface (`crates/perigee-host/src/backends/windows_worker.rs`, unconditional all OSes)
- `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum DesktopSyncAction { KeepExisting, SwitchAndReplace }`
- `pub fn decide_desktop_sync_action(current_desktop_name: Option<&str>, input_desktop_name: Option<&str>) -> DesktopSyncAction`
  - Returns `DesktopSyncAction::KeepExisting` if and only if both `current_desktop_name` and `input_desktop_name` are `Some(name)` with non-empty strings that match case-insensitively (`eq_ignore_ascii_case`).
  - Returns `DesktopSyncAction::SwitchAndReplace` whenever `current_desktop_name` is `None` (first sync on thread), `input_desktop_name` is `None` or empty, or the desktop names differ (e.g., `"Default"` ↔ `"Winlogon"`).

### §2.2 Windows Thread-Local `HDESK` Cache (`#[cfg(target_os = "windows")]` in `win32_wts`)
- `pub fn sync_thread_to_input_desktop() -> Result<Option<String>>` (signature unchanged; re-exported from `windows_worker` and `backends/mod.rs` under `#[cfg(target_os = "windows")]`):
  - Maintains a `thread_local! { static THREAD_DESKTOP: RefCell<ThreadDesktopState> = ... }` initialized once per thread with:
    - `initial_desktop: Option<HDESK>` obtained via `unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok()` (system-owned; **never** passed to `CloseDesktop`).
    - `owned_desktop: Option<OwnedDesktop>` initialized to `None`.
    - `desktop_name: Option<String>` initialized to `None`.
  - On each call:
    1. Opens the active input desktop with `OpenInputDesktop(...)`, wrapped immediately in `OwnedDesktop`.
    2. Queries `UOI_NAME` via `GetUserObjectInformationW` into `desktop_name: Option<String>`.
    3. Evaluates `decide_desktop_sync_action(cached_name, desktop_name.as_deref())` under a brief `THREAD_DESKTOP.with(|cell| ...)` borrow:
       - `KeepExisting`: drops the newly opened `OwnedDesktop` (closing the unattached handle cleanly via `CloseDesktop` with zero `ERROR_BUSY`), skips `SetThreadDesktop`, and returns `Ok(desktop_name)`.
       - `SwitchAndReplace`: calls `unsafe { SetThreadDesktop(new_hdesk.raw()) }.context("SetThreadDesktop failed")?` **before** mutating thread-local state (so on `SetThreadDesktop` error, `new_hdesk` is dropped cleanly and thread-local state stays intact); on `Ok(())`, stores `desktop_name.clone()` and replaces `owned_desktop` with `Some(new_hdesk)`, then drops the **previous** `Option<OwnedDesktop>` after `SetThreadDesktop` has already detached it from the thread (so `CloseDesktop` succeeds without `ERROR_BUSY`).
  - `impl Drop for ThreadDesktopState`: when `self.owned_desktop.take()` is `Some(owned)`, attempts `let _ = unsafe { SetThreadDesktop(initial) };` if `self.initial_desktop` is `Some(initial)` and `!initial.is_invalid()`, then drops `owned` (`CloseDesktop`); **never** closes `self.initial_desktop`.
  - Every `unsafe` block must carry an explicit `// SAFETY:` comment; zero `.unwrap()` / `.expect()` in non-test code.

### §2.3 Redundant Capture-Loop Desktop Sync Removal (`crates/perigee-host/src/host.rs`)
- In `#[cfg(target_os = "windows")]` `HostTool::CaptureWorker`: remove the redundant `crate::backends::sync_thread_to_input_desktop()` call in the `capturer.capture_next_frame()` `Err` branch immediately before `break` (the outer `while !stop_flag` loop already invokes `sync_thread_to_input_desktop()` at the top of the next iteration after `capturer` is dropped).

---

## §3 Bounded Windows `capture-worker` Session-Switch & Retry Recovery (`perigee_host`, `BUG-0130`, `BUG-0076`, `FEAT-0010`)

### §3.1 Cross-Platform Recovery Decision Surface (`crates/perigee-host/src/backends/windows_worker.rs`, unconditional all OSes)
- `pub const WINDOWS_WORKER_MAX_CONNECT_RETRIES: u32 = 20;` (20 × 250 ms = ~5 s tolerance for transient desktop/UAC switches before exiting for broker respawn).
- `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum WindowsWorkerRecoveryAction { Retry, ExitSessionChanged, ExitRetryLimitExceeded }`
- `pub fn decide_windows_worker_recovery(worker_session_id: u32, active_console_session_id: u32, consecutive_connect_failures: u32) -> WindowsWorkerRecoveryAction`
  - Returns `WindowsWorkerRecoveryAction::ExitSessionChanged` whenever `active_console_session_id == 0 || active_console_session_id == WINDOWS_NO_CONSOLE_SESSION || active_console_session_id != worker_session_id`.
  - Otherwise returns `WindowsWorkerRecoveryAction::ExitRetryLimitExceeded` whenever `consecutive_connect_failures >= WINDOWS_WORKER_MAX_CONNECT_RETRIES`.
  - Otherwise returns `WindowsWorkerRecoveryAction::Retry`.

### §3.2 Windows-Only Session ID Query (`#[cfg(target_os = "windows")]` in `win32_wts`)
- `pub fn query_worker_session_ids() -> Result<(u32, u32)>`:
  - Queries the calling process's WTS session ID via `ProcessIdToSessionId(GetCurrentProcessId(), &mut worker_sid)` and the active console session ID via `WTSGetActiveConsoleSessionId()`.
  - Returns `Ok((worker_sid, active_console_sid))`.

### §3.3 Module Re-Exports (`crates/perigee-host/src/backends/mod.rs`)
- Unconditionally re-export from `windows_worker`: `DesktopSyncAction`, `WINDOWS_WORKER_MAX_CONNECT_RETRIES`, `WindowsWorkerRecoveryAction`, `decide_desktop_sync_action`, `decide_windows_worker_recovery` (preventing cross-OS `dead_code` warnings under `-D warnings` and preserving root-module access).
- Under `#[cfg(target_os = "windows")]`, re-export `query_worker_session_ids` alongside `Win32WtsSpawner` and `sync_thread_to_input_desktop`.

### §3.4 Windows `HostTool::CaptureWorker` Recovery Wiring (`crates/perigee-host/src/host.rs`)
- Inside `#[cfg(target_os = "windows")]` `HostTool::CaptureWorker`:
  - Maintain `consecutive_connect_failures: u32 = 0` outside the outer `while !stop_flag.load(Ordering::Acquire)` loop.
  - On `WindowsDxgiCapturer::connect_live(*output)` `Ok(capturer)`: reset `consecutive_connect_failures = 0`.
  - On `WindowsDxgiCapturer::connect_live(*output)` `Err(err)`:
    - Increment `consecutive_connect_failures = consecutive_connect_failures.saturating_add(1)`.
    - Call `crate::backends::query_worker_session_ids()`:
      - `Ok((worker_sid, active_sid))`: match `crate::backends::decide_windows_worker_recovery(worker_sid, active_sid, consecutive_connect_failures)`:
        - `Retry`: log warning, sleep `250ms`, and `continue`.
        - `ExitSessionChanged` | `ExitRetryLimitExceeded`: log structured diagnostic (`info!`/`warn!`), `drop(stdout);`, and call `std::process::exit(0)` (clean binary-pipe EOF so parent `WindowsWorkerCapturer` never receives trailing ASCII on stdout).
      - `Err(session_err)`: if `consecutive_connect_failures >= crate::backends::WINDOWS_WORKER_MAX_CONNECT_RETRIES`, log warning, `drop(stdout);`, and call `std::process::exit(0)`; otherwise log warning, sleep `250ms`, and `continue`.
  - On `capturer.capture_next_frame()` `Err(err)`:
    - Immediately call `crate::backends::query_worker_session_ids()`: if `Ok((worker_sid, active_sid))` and `crate::backends::decide_windows_worker_recovery(worker_sid, active_sid, 0) == crate::backends::WindowsWorkerRecoveryAction::ExitSessionChanged`:
      - Log structured `info!`, `drop(capturer);`, `drop(stdout);`, and call `std::process::exit(0)` so Fast User Switching or console detach exits immediately without waiting for `connect_live` retries.
    - Otherwise (still in the active console session, e.g., lock screen / UAC `WinSta0\Default` ↔ `WinSta0\Winlogon`): sleep `100ms` and `break` to drop `capturer` and reconnect via the outer loop (`sync_thread_to_input_desktop()` + `connect_live`).

---

## §4 Cross-Step Invariants & Ownership Boundaries

- **Dependency chain:**
  - `STEP 19BA` (`[PRE_GATE]: true`) fixes `perigee-client/src/decode.rs` (`BUG-0128`) independently.
  - `STEP 19BB` (`[PRE_GATE]: true`) implements `§2.1`, `§2.2`, `§3.1`, `§3.2`, `§3.3`, and all cross-platform unit + blocking-pipe recovery tests in `windows_worker.rs` and `backends/mod.rs`.
  - `STEP 19BC` depends on `STEP 19BB` (wires `§2.3` and `§3.4` in `crates/perigee-host/src/host.rs`).
- **Workspace Lint & Safety Invariants:** Zero `.unwrap()`/`.expect()` in non-test production code (`Cargo.toml:119-121`, `clippy.toml:1-2`); every `unsafe` Win32 FFI block carries `// SAFETY:`; zero `Cargo.toml` or `Cargo.lock` modifications; `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --all-targets --locked` must pass at every step boundary.
- **Stage & Backlog Discipline:** Nebulous stage remains `production` (`TASK-0233` `v0.1.0-rc1` cut stays deferred until `FEAT-0008`). Backlog items `BUG-0131` and `TASK-0251` remain parked in `backlog` and are untouched by Phase 19b.

---

## §5 Nebulous Traceability

| Nebulous ID | Severity | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :---: | :--- | :--- |
| `BUG-0128` | `high` | `§1.1` | `STEP 19BA`, `[USER] 19BD` |
| `BUG-0129` | `high` | `§2.1`, `§2.2`, `§2.3`, `§3.3` | `STEP 19BB`, `STEP 19BC`, `[USER] 19BD` |
| `BUG-0130` | `high` | `§3.1`, `§3.2`, `§3.3`, `§3.4` | `STEP 19BB`, `STEP 19BC`, `[USER] 19BD` |
| `TASK-0175` | `low` | `§1.1`, `§4` | `STEP 19BA`, `[USER] 19BD` (close once Windows CI green) |
| `BUG-0076`, `FEAT-0010` | `high` | `§2.1–§2.3`, `§3.1–§3.4` | `STEP 19BB`, `STEP 19BC`, `[USER] 19BD` |
| `BUG-0119`, `BUG-0124`, `TASK-0240`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `FEAT-0005`, `FEAT-0006` | `high` / `medium` / `low` | `§4` | `[USER] 19BD` (carried over from `[USER] 19AF` / `[USER] 18CD`) |
