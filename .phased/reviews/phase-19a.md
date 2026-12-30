# Phase 19a review

- **Range:** `86ff774e2cf6e6873e014b487d748b3081722119..6c92c35a181570da75bb26c71da2cfac91a323fa` (`86ff774..6c92c35`)
- **Reviewed code files:** `Cargo.toml`, `crates/perigee-cli/tests/loopback.rs`, `crates/perigee-client/src/decode.rs`, `crates/perigee-client/src/decode_mf.rs`, `crates/perigee-client/src/session.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/backends/windows_worker.rs`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/backends/worker_pipe.rs`, `crates/perigee-host/src/daemon.rs`, `crates/perigee-host/src/encoder_mf.rs`, `crates/perigee-host/src/host.rs`, `crates/perigee-host/src/lib.rs`, `crates/perigee-protocol/src/lib.rs`, `crates/perigee-protocol/tests/wire_tests.rs`, `packaging/windows/perigee.wxs`

## Independent pass

### Findings

1. **`crates/perigee-client/src/decode.rs:11` — `regression`**
   - **Trigger:** Compiling `perigee-client` (`lib` and `lib test`) on `target_os = "windows"` with `-D warnings` (reproduced by Windows CI cross-platform clippy run).
   - **Effect:** Removing the `VideoCodec::H265 => bail!(...)` match arm from `ClientVideoDecoder::decode` left `bail` in `use anyhow::{Result, bail};` completely unused on Windows (all remaining `bail!` invocations in `decode.rs` are under `#[cfg(target_os = "linux")]` or `#[cfg(not(any(target_os = "linux", target_os = "windows")))]`). Fails Windows CI compilation with `error: unused import: bail`.

2. **`crates/perigee-host/src/backends/windows_worker.rs:649-657, 916-977` & `crates/perigee-host/src/host.rs:948-954, 1029-1037` — `new defect`**
   - **Trigger:** Any active Windows `follow-seat` session forwarding remote input events in `HostTool::CaptureWorker`'s stdin thread (`host.rs:949`) or reattaching the capture thread on DXGI error (`host.rs:979, 1030`).
   - **Effect:** `sync_thread_to_input_desktop()` opens a new `HDESK` handle via `OpenInputDesktop`, binds it to the calling thread with `SetThreadDesktop(hdesk.raw())`, and immediately drops `OwnedDesktop(hdesk)` on return. In Win32, `CloseDesktop` fails with `ERROR_BUSY` for a desktop handle still assigned to a thread; `OwnedDesktop::drop` silently ignores this error (`let _ = unsafe { CloseDesktop(self.0) };`). On the next call (every mouse move / key event), `SetThreadDesktop` replaces the thread's desktop with a brand-new `HDESK` handle while the prior handle is never closed, creating an unbounded kernel `HDESK` handle leak on every input event. Sustained mouse motion will exhaust the worker's desktop/USER handle quota and permanently break `OpenInputDesktop` / `SendInput`. Additionally, `host.rs:1030` calls `sync_thread_to_input_desktop()` right before `break;` while `capturer` is still alive, only for line 979 to call it again immediately upon loop re-entry.

3. **`crates/perigee-host/src/host.rs:978-1055` & `crates/perigee-host/src/backends/windows_worker.rs:500-532` — `new defect`**
   - **Trigger:** Active Windows console session switches from Session 1 to Session 2 (Fast User Switching) or detaches (`WINDOWS_NO_CONSOLE_SESSION`) while a Windows `follow-seat` `capture-worker` is running in Session 1.
   - **Effect:** When Session 1 loses the console, DXGI capture fails (`DXGI_ERROR_ACCESS_LOST` / `E_ACCESSDENIED`) and breaks to the outer `while !stop_flag` loop (`host.rs:978`), where `WindowsDxgiCapturer::connect_live(*output)` fails and retries indefinitely (`sleep(250ms); continue;`, `host.rs:989-997`) without writing to stdout or exiting. Meanwhile, the parent `WindowsWorkerCapturer::capture_next_frame()` (`windows_worker.rs:507-532`) only calls `poll_session()` between reads and blocks indefinitely in `read_worker_message(&mut running.reader)`. Because the worker never exits/closes stdout and the parent never wakes up to re-poll `WTSGetActiveConsoleSessionId()`, the stream hangs permanently across console session switches or disconnects until the client disconnects.

4. **`crates/perigee-host/src/backends/windows_worker.rs:843-866` — `new defect`**
   - **Trigger:** Spawning a cross-session `capture-worker` from the `LocalSystem` Session-0 `PerigeeHost` service (`Win32WtsSpawner::spawn_worker`).
   - **Effect:** Passing `STARTF_USESTDHANDLES` with `hStdError: HANDLE::default()` (`NULL`) discards all `tracing` diagnostics written to stderr by the Session-0 spawned worker (unlike the same-session path which inherits stderr), making live service DXGI/desktop/SendInput failures invisible. Additionally, calling `CreateProcessAsUserW` with `bInheritHandles: true` without `EXTENDED_STARTUPINFO_PRESENT` + `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` allows concurrently created inheritable pipe handles from another session/worker to leak into the child, preventing clean EOF on teardown.

5. **`crates/perigee-host/src/backends/windows_worker.rs:481-483, 1126-1345` — `test defect`**
   - **Trigger:** `test_windows_worker_capturer_spawns_forwards_input_and_switches_sessions`.
   - **Effect:** `FakeSpawner` pre-populates stdout and drops the write end immediately, and the test changes `active_session` only between `capture_next_frame()` calls with `poll_interval = Duration::ZERO`, so it does not exercise a silent/retrying worker blocking `read_worker_message` across a session switch (Finding 3). Separately, `WindowsWorkerCapturer::is_live_display()` unconditionally returns `true` even before a worker spawns or during `HoldIdle` (diverging from Linux `WorkerCapturer::is_live_display()`, which checks `self.current.is_some()`), and line 1253 asserts `true` while idle.

### Verified on Linux host
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed on Linux x86_64.
- `cargo test --workspace --locked`: all unit and integration tests passed on Linux x86_64.
- Static audit of `win32_wts` FFI signatures against cached `windows-0.62.2` crate source: all Win32 types, constants, and function signatures match.
- Sensitive data scan across entire phase diff: clean (no real IPs, hostnames, emails, tokens, or internal paths).

### Not checked
- Native compilation/clippy/test execution on `windows-latest` and `macos-latest` runners (audited statically + user-supplied Windows CI clippy failure log).
- Live WiX v4 MSI build/install of `packaging/windows/perigee.wxs` and live Windows `LocalSystem` Session-0 -> Session-1 `CreateProcessAsUserW` / `WinSta0\Default` + `WinSta0\Winlogon` execution.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step contract evaluation
- **STEP 19AA (`TASK-0245`, closed):** Met. `Cargo.toml` added all 5 Win32 features without `Cargo.lock` changes; `worker_pipe.rs` extracted cleanly with `write_worker_input_event` / `read_worker_input_event` and re-exports in `worker.rs` and `backends/mod.rs`.
- **STEP 19AB (`TASK-0246`, closed):** Implemented `.phased/interfaces/phase-19a.md` §2.1–§2.2 and updated `.rocket/components/perigee_host.toml` as specified. Independent Findings 2, 4, and 5 expose design/implementation gaps in the Windows FFI and test coverage (details below).
- **STEP 19AC (`TASK-0247`, closed):** Implemented §2.3 (`host.rs`, `daemon.rs`, `lib.rs`, `packaging/windows/perigee.wxs`) as specified. Independent Finding 3 exposes a cross-step deadlock between the worker's unbounded `connect_live` retry loop (§2.3) and `WindowsWorkerCapturer`'s synchronous stdout read (§2.1).
- **STEP 19AD (`TASK-0248`, closed):** Met. All 6 unbounded async waits in `daemon.rs` tests are wrapped in 5s `tokio::time::timeout` and host/CLI callers migrated off `VideoCodec::H265` and `ControlMessage::KeepAlive`.
- **STEP 19AE (`TASK-0249`, deferred once at `4d285f3`, restaged at `12ac5ca` with `daemon.rs` wildcard removal + `TASK-0250`, closed at `6c92c35`):**
  - **Deferral/restage audit:** Ratify `12ac5ca` — removing the now-unreachable `_ => {}` arm in `daemon.rs:843` was required after pruning dead `ControlMessage` variants.
  - **Contract gap (Finding 1):** Violated `Must still work` / `Goal` (clean compilation on Linux, Windows, and macOS under `-D warnings`) by leaving `bail` imported in `crates/perigee-client/src/decode.rs:11` unused on `target_os = "windows"`.
- **`[USER] 19AF`:** Blocked by Finding 1's Windows CI failure; live Windows `LocalSystem` service and cross-OS CI confirmation remain pending.

### Nebulous lifecycle stage check
- `neb stage --json`: `active_phase = "production"` (85/110 items complete).
- Plan header (`**Nebulous stage:** production`) and `.phased/interfaces/phase-19a.md §4` explicitly keep the repo in `production` (deferring `TASK-0233` `v0.1.0-rc1` cut and `production -> post_production` until `FEAT-0008` client scaling and headless display support are ready). Latest git tag remains legacy `v0.0.3-rc1`.
- **Stage transition:** None proposed (remain in `production`).

### Rocket Bench hierarchy check
- `.rocket/components/perigee_host.toml` modified in `STEP 19AB`.
- `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with **zero `[ERROR]`** and **zero `[WARN] HierarchyDrift`** (only 3 pre-existing unpushed-local-features warnings on `perigee_core`, `perigee_snapshots`, `perigee_tui`).

### Finding origins
- **Finding 1 (`decode.rs:11`):** `coder` (missed Windows-only unused import when removing `VideoCodec::H265` in `STEP 19AE`).
- **Finding 2 (`windows_worker.rs:649-657, 916-977` & `host.rs:948-954, 1029-1037`):** `plan` (§2.2 specified immediate RAII `CloseDesktop` after `SetThreadDesktop`, and §2.3 specified calling `sync_thread_to_input_desktop()` on every input event).
- **Finding 3 (`host.rs:978-1055` & `windows_worker.rs:500-532`):** `plan` (§2.3 specified infinite `connect_live` retry while §2.1 blocks `capture_next_frame()` on stdout between `poll_session()` ticks).
- **Finding 4 (`windows_worker.rs:843-866`):** `coder` (§2.2 left stderr and handle-list inheritance unspecified; coder passed `HANDLE::default()` for `hStdError` and unguarded `bInheritHandles = true`).
- **Finding 5 (`windows_worker.rs:481-483, 1126-1345`):** `plan` (§2.1 specified `is_live_display() -> true` and the mock-spawner test shape).

## Finding Triage Cards

### F1 — Windows Clippy build failure: unused `bail` import in `perigee-client/src/decode.rs`
- **Class:** `regression` (also `contract gap` on `STEP 19AE`)
- **Origin:** `coder`
- **Location:** `perigee_client` (`crates/perigee-client/src/decode.rs:11`)
- **Impact:** Hard Windows CI build/clippy failure (`error: unused import: bail` under `-D warnings`) blocking `perigee-client` (`lib` and `lib test`) and `[USER] 19AF`.
- **Fix sketch:** Split line 11 into `use anyhow::Result;` and `#[cfg(not(target_os = "windows"))] use anyhow::bail;`. Blast radius: 1 file (`crates/perigee-client/src/decode.rs`).
- **Recommended disposition:** `[next-phase]` (`high`, scope `perigee_client`) — immediate CI blocker.

### F2 — Unbounded Win32 `HDESK` kernel handle leak in `sync_thread_to_input_desktop()` on every input event
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/backends/windows_worker.rs:649-657, 916-977`; `crates/perigee-host/src/host.rs:948-954, 1029-1037`)
- **Impact:** Runtime desktop-handle exhaustion on live Windows `follow-seat` sessions: every mouse/keyboard event opens a new `HDESK` via `OpenInputDesktop`, binds it via `SetThreadDesktop`, and fails `CloseDesktop` with `ERROR_BUSY` on drop, leaking 100s of kernel handles/sec until `OpenInputDesktop`/`SendInput` permanently fail. Also drops redundant pre-`break` desktop sync at `host.rs:1030`.
- **Fix sketch:** Track the thread's last owned `HDESK` + desktop name in a `thread_local!` (comparing `GetUserObjectInformationW(UOI_NAME)` against the current desktop): if unchanged, close the newly opened `HDESK` immediately without calling `SetThreadDesktop`; if changed, call `SetThreadDesktop(new)`, then close the previously owned `HDESK` (never closing the initial desktop) and store `new`. Remove the redundant `sync_thread_to_input_desktop()` call at `host.rs:1029-1037` before `break`. Blast radius: 2 files (`windows_worker.rs`, `host.rs`).
- **Recommended disposition:** `[next-phase]` (`high`, scope `perigee_host`) — breaks live Windows `follow-seat` input under normal mouse movement.

### F3 — Permanent hang in Windows `follow-seat` on Fast User Switching or console disconnect
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/host.rs:978-1055`; `crates/perigee-host/src/backends/windows_worker.rs:500-532`)
- **Impact:** Runtime freeze on live Windows `follow-seat` sessions when switching console sessions (Session 1 -> Session 2) or detaching the console: the old worker retries `connect_live` forever without exiting or writing stdout, while the parent blocks indefinitely in `read_worker_message` and never re-polls `WTSGetActiveConsoleSessionId()`.
- **Fix sketch:** Have the Windows `capture-worker` query its own session ID (`ProcessIdToSessionId`) and compare against `WTSGetActiveConsoleSessionId()` on `connect_live`/capture errors (exiting cleanly immediately on session mismatch and after a bounded consecutive `connect_live` retry limit such as 20 attempts / ~5s for transient desktop switches), and add a unit test covering worker stdout EOF/exit recovery during a session switch. Blast radius: 2 files (`host.rs`, `windows_worker.rs`).
- **Recommended disposition:** `[next-phase]` (`high`, scope `perigee_host`) — breaks core WTS session-following contract (`BUG-0076`, `FEAT-0010` Deliverable 4).

### F4 — Session-0 `CreateProcessAsUserW` discards worker stderr (`HANDLE::default()`) and inherits all inheritable handles
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/backends/windows_worker.rs:843-866`)
- **Impact:** Runtime observability & concurrency risk in Windows service mode: worker `tracing` warnings/errors on stderr are silently discarded when spawned from Session 0, and unguarded `bInheritHandles = true` can leak another concurrent worker's pipe handles into the child (delaying EOF teardown).
- **Fix sketch:** Forward worker stderr to a bounded log-reader pipe (or inherit/redirect to service stderr) and restrict handle inheritance via `STARTUPINFOEXW` + `InitializeProcThreadAttributeList` / `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` limited strictly to the child's stdin/stdout/stderr handles. Blast radius: 1–2 files (`windows_worker.rs`, `Cargo.toml` if extra threading feature needed).
- **Recommended disposition:** `[backlog]` (`medium`, scope `perigee_host`) — non-blocking for single-session Windows verification; see Decision Brief below if you want stderr logging visible during `[USER] 19AF`.

### F5 — `WindowsWorkerCapturer` idle `is_live_display()` parity and session-switch mock test gap
- **Class:** `test defect`
- **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/backends/windows_worker.rs:481-483, 1126-1345`)
- **Impact:** Low/test-only: `is_live_display()` returns `true` even before a worker spawns or during `HoldIdle` (diverging from Linux `WorkerCapturer::is_live_display()`, which checks `self.current.is_some()`), and the mock spawner pre-writes frames and closes stdout immediately rather than exercising a silent/stalled worker across a session switch.
- **Fix sketch:** Return `self.state.lock()...current.is_some()` from `WindowsWorkerCapturer::is_live_display()` (matching Linux `WorkerCapturer`) and extend `windows_worker.rs` tests to assert `false` before spawn / during `HoldIdle` and `true` while active (silent-worker session-switch test covered alongside F3). Blast radius: 1 file (`windows_worker.rs`).
- **Recommended disposition:** `[backlog]` (`low`, scope `perigee_host`) — low-severity parity & test hardening (the blocking-stdout switch regression test will be included with F3).

## Handoff

- **Verdict:** BLOCKED (`FAIL`) — 3 `high` next-phase blockers (`BUG-0128`, `BUG-0129`, `BUG-0130`) and 2 backlog items (`BUG-0131`, `TASK-0251`).
- **Active Nebulous stage:** `production` (no stage transition; `TASK-0233` RC cut remains deferred until `FEAT-0008`).
- **Next-phase (`production`, `pending`):**
  - `BUG-0128` (`high`, `perigee_client`): Windows Clippy `unused_imports` on `bail` at `crates/perigee-client/src/decode.rs:11` (CI blocker; gate `use anyhow::bail;` with `#[cfg(not(target_os = "windows"))]`).
  - `BUG-0129` (`high`, `perigee_host`): Unbounded Win32 `HDESK` leak in `sync_thread_to_input_desktop()` on every input event (`windows_worker.rs:649-657,916-977`, `host.rs:949`) + redundant pre-`break` desktop sync (`host.rs:1029-1037`).
  - `BUG-0130` (`high`, `perigee_host`): Windows `follow-seat` `capture-worker` retries `connect_live` forever on session switch/disconnect (`host.rs:978-1055`), hanging `WindowsWorkerCapturer` (`windows_worker.rs:500-532`); exit on WTS session mismatch / bounded retry cap + add recovery test.
- **Backlog (`backlog`, `pending`):**
  - `BUG-0131` (`medium`, `perigee_host`): Session-0 `CreateProcessAsUserW` sets `hStdError = NULL` and unguarded `bInheritHandles = true` (`windows_worker.rs:843-866`).
  - `TASK-0251` (`low`, `perigee_host`): `WindowsWorkerCapturer::is_live_display()` idle parity (`current.is_some()`) and unit-test coverage (`windows_worker.rs:481-483,1126-1345`).
- **Held open (`Advances:`):** `TASK-0175` (awaiting `BUG-0128` Windows CI green), `BUG-0076` & `FEAT-0010` (awaiting `BUG-0129`/`BUG-0130` + `[USER] 19AF`).
- **Deferred steps to re-split:** None (`STEP 19AE` restage `12ac5ca` ratified; `[USER] 19AF` carries into Phase 19b).
- **Decisions for user:** None.

