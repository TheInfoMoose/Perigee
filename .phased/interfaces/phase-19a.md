# Phase 19a Authoritative Interface Reference

**Phase goal:** Implement unattended Windows WTS Session-0 → active console session capture & input worker brokering (`MediaMode::FollowSeat` on Windows + `LocalSystem` MSI service configuration, advancing `BUG-0076` and completing `FEAT-0010` Deliverable 4) and complete the pre-v1.0 `perigee-protocol` wire variant audit & bounded async unit-test wait hardening (`TASK-0175`), while remaining in Nebulous stage `production` (RC cut `TASK-0233` deferred until client scaling and full headless access `FEAT-0008` are ready).
**Scope:** Root `Cargo.toml` (`windows` crate features), `perigee_host` (`crates/perigee-host`), `packaging` (`packaging/windows/perigee.wxs`), `perigee_protocol` (`crates/perigee-protocol`), `perigee_client` (`crates/perigee-client`), `perigee_cli` (`crates/perigee-cli/tests/loopback.rs`), and `.rocket/components/perigee_host.toml`.

---

## §1 Cross-Platform Worker Pipe Protocol & Windows Feature Set (`perigee_host`, `BUG-0076`, `FEAT-0010`)

### §1.1 Root `Cargo.toml` `windows` Features
Add the following Win32 feature flags to `[workspace.dependencies].windows.features` in `Cargo.toml` (maintaining sorted order; zero crate version changes and zero `Cargo.lock` modifications):
- `"Win32_Security"`
- `"Win32_System_Pipes"`
- `"Win32_System_RemoteDesktop"`
- `"Win32_System_StationsAndDesktops"`
- `"Win32_System_Threading"`

### §1.2 `crates/perigee-host/src/backends/worker_pipe.rs` (Unconditional, All OSes)
Extract the platform-independent `capture-worker` pipe framing helpers out of `crates/perigee-host/src/backends/worker.rs` into `crates/perigee-host/src/backends/worker_pipe.rs`, and add length-prefixed `InputEvent` pipe helpers for bidirectional Windows worker stdin IPC:
- `pub const WORKER_MAX_PIPE_FRAME_BYTES: usize = 64 * 1024 * 1024;`
- `pub(crate) const WORKER_RAW_FRAME_MAGIC: u32 = 0x5052_4631;`
- `pub(crate) const WORKER_RAW_FRAME_HEADER_LEN: usize = 37;`
- `pub type LayoutSink = Arc<dyn Fn(Vec<MonitorInfo>, u32) + Send + Sync>;`
- `pub enum WorkerMessage { Frame(CapturedFrame), DisplayLayout(Vec<MonitorInfo>) }` (`#[derive(Debug, Clone)]`)
- `pub fn write_worker_frame(writer: &mut impl Write, frame: &CapturedFrame) -> Result<()>` (preserves exact `PRF1` magic `0x5052_4631`, 37-byte LE header, `Bgra8 = 0` / `Rgba8 = 1` tag, geometry validation, and 64 MiB limit).
- `pub fn read_worker_message(reader: &mut impl Read) -> Result<WorkerMessage>` (reads either `PRF1` binary frame or length-prefixed `WireMessage::Video` / `TopologyMessage::DisplayLayout`).
- `pub fn read_worker_frame(reader: &mut impl Read) -> Result<CapturedFrame>` (delegates to `read_worker_message` and rejects non-frame messages).
- `pub fn write_worker_input_event(writer: &mut impl Write, event: &InputEvent) -> Result<()>`
  - Encodes `WireMessage::Input(event.clone())` via `perigee_protocol::encode_length_prefixed`, writes all bytes to `writer`, and flushes `writer`.
- `pub fn read_worker_input_event(reader: &mut impl Read) -> Result<Option<InputEvent>>`
  - Reads the 4-byte LE length prefix (retrying `ErrorKind::Interrupted`):
    - Clean EOF at byte 0 (no partial header bytes read) returns `Ok(None)` so closing stdin signals polite worker shutdown.
    - EOF after 1..=3 header bytes or mid-payload returns `Err(...)`.
    - Rejects lengths exceeding `perigee_protocol::MAX_WIRE_FRAME_BYTES`.
    - Decodes via `perigee_protocol::decode_wire_message` and returns `Ok(Some(event))` for `WireMessage::Input(event)`, or `Err(...)` for any other `WireMessage` variant.

### §1.3 Module & Re-Export Invariant
- `crates/perigee-host/src/backends/mod.rs`: unconditionally declares `pub mod worker_pipe;` and re-exports `LayoutSink`, `WORKER_MAX_PIPE_FRAME_BYTES`, `WorkerMessage`, `read_worker_frame`, `read_worker_input_event`, `read_worker_message`, `write_worker_frame`, `write_worker_input_event`.
- `crates/perigee-host/src/backends/worker.rs` (`#[cfg(target_os = "linux")]`): re-exports `pub use super::worker_pipe::{LayoutSink, WORKER_MAX_PIPE_FRAME_BYTES, WorkerMessage, read_worker_frame, read_worker_message, write_worker_frame};` and imports `super::worker_pipe::{WORKER_RAW_FRAME_HEADER_LEN, WORKER_RAW_FRAME_MAGIC}` (used by existing `worker.rs` tests), removing duplicate copies while keeping `backends/mod.rs`'s Linux `pub use worker::{WorkerCapturer, WorkerCommand, WorkerStopper};` free of duplicate-symbol conflicts.

---

## §2 Windows WTS Session-0 Broker & Worker Architecture (`perigee_host`, `BUG-0076`, `FEAT-0010`)

### §2.1 Cross-Platform Session State Machine & Broker Core (`crates/perigee-host/src/backends/windows_worker.rs`)
All non-FFI types, traits, decision logic, command formatting, input forwarding, and lifecycle management compile unconditionally on Linux, Windows, and macOS so unit tests execute on every CI OS:
- `pub const WINDOWS_NO_CONSOLE_SESSION: u32 = u32::MAX;` (`0xFFFF_FFFF`)
- `pub const WINDOWS_SESSION_POLL_INTERVAL: Duration = Duration::from_secs(2);`
- `pub const WINDOWS_WORKER_EXIT_TIMEOUT: Duration = Duration::from_secs(2);`
- `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum WindowsSessionDecision { KeepCurrent, Spawn(u32), HoldIdle }`
- `pub fn decide_windows_session_action(current_session: Option<u32>, active_console_session: u32) -> WindowsSessionDecision`
  - Returns `HoldIdle` whenever `active_console_session == 0 || active_console_session == WINDOWS_NO_CONSOLE_SESSION` (never spawns a capture/input worker in Session 0 or when no physical console session is attached).
  - Returns `KeepCurrent` when `current_session == Some(active_console_session)`.
  - Returns `Spawn(active_console_session)` when `active_console_session >= 1 && active_console_session != WINDOWS_NO_CONSOLE_SESSION` and `current_session != Some(active_console_session)`.
- `#[derive(Debug, Clone, PartialEq, Eq)] pub struct WindowsWorkerCommand { pub program: PathBuf, pub prefix_args: Vec<String> }`
  - `pub fn current() -> Result<Self>`: resolves `std::env::current_exe()`; detects `perigee` / `perigee.exe` (case-insensitive file stem `"perigee"`) to add `prefix_args = vec!["host".to_string()]`, otherwise empty `prefix_args`.
  - `pub fn worker_args(&self, output: usize, codec: HostCodec) -> Vec<String>`: produces `[prefix_args..., "capture-worker", "--output", output.to_string(), "--codec", codec_str]` where `codec_str` is `"raw" | "av1" | "h264"`.
  - `pub fn format_win32_command_line(&self, output: usize, codec: HostCodec) -> String`: quotes `program` and each argument per Windows `CommandLineToArgvW` quoting rules (handling spaces, embedded quotes, and trailing backslashes) for `CreateProcessAsUserW`.
- `pub struct SpawnedWindowsWorker`:
  - `pub session_id: u32`
  - `pub stdin: Box<dyn Write + Send>`
  - `pub stdout: Box<dyn Read + Send>`
  - `pub terminator: Box<dyn FnOnce(Duration) + Send>` (called after dropping `stdin` to wait up to `timeout` for polite exit and force-terminate on timeout)
- `pub trait WindowsWorkerSpawner: Send`:
  - `fn active_console_session_id(&mut self) -> Result<u32>;`
  - `fn spawn_worker(&mut self, session_id: u32, command: &WindowsWorkerCommand, output: usize, codec: HostCodec) -> Result<SpawnedWindowsWorker>;`
- `pub struct WindowsWorkerStopper` (`Clone`):
  - `pub fn stop(&self)` (sets sticky stop flag and drops the shared active worker `stdin` handle immediately so any blocked worker exits promptly even while `capture_next_frame` is waiting on stdout).
  - `pub fn is_stopped(&self) -> bool`
- `pub struct WindowsWorkerInputInjector`:
  - Implements `crate::HostInputInjector` (`fn inject_input(&self, event: &InputEvent) -> Result<()>`).
  - Writes length-prefixed `WireMessage::Input` via `worker_pipe::write_worker_input_event` to the broker's active worker `stdin` pipe under a shared `Arc<Mutex<Option<Box<dyn Write + Send>>>>`.
  - When no worker is currently active (`None`, e.g., `HoldIdle` or stopped), returns `Ok(())` without panicking or failing the session. On broken pipe / write error, logs a warning and clears the dead stdin handle (returning `Ok(())` so the capture loop respawns cleanly on the next frame/poll).
- `pub struct WindowsWorkerCapturer`:
  - `pub fn new_with_spawner(command: WindowsWorkerCommand, output: usize, spawner: Box<dyn WindowsWorkerSpawner>) -> Self`
  - `pub fn with_codec(self, codec: HostCodec) -> Self`
  - `pub fn with_layout_sink(self, sink: LayoutSink) -> Self`
  - `pub fn input_injector(&self) -> Arc<WindowsWorkerInputInjector>`
  - `pub fn stopper(&self) -> WindowsWorkerStopper`
  - Wraps mutable `Send`-only fields (`spawner`, active worker stdout/terminator) behind `std::sync::Mutex<...>` so `WindowsWorkerCapturer` cleanly satisfies `FrameCapturer: Send + Sync`.
  - Implements `FrameCapturer`:
    - `backend_type(&self) -> CaptureBackendType::WindowsDxgi`.
    - `is_live_display(&self) -> true`.
    - `enumerate_monitors(&self) -> Result<Vec<MonitorInfo>>`: returns the most recently cached `DisplayLayout` monitors received from the worker (empty `Vec` before first layout).
    - `capture_next_frame(&mut self) -> Result<CapturedFrame>`:
      - Checks `stopper.is_stopped()` first and returns an error (`"windows capture worker stopped"`) when stopped.
      - Polls `active_console_session_id()` on startup and every `WINDOWS_SESSION_POLL_INTERVAL` (backing off repeated poll failure warnings; on poll failure, preserves the current worker or repeats `last_frame` rather than ending the session).
      - Applies `decide_windows_session_action`: on `HoldIdle`, tears down any running worker (clears shared stdin, calls `terminator(WINDOWS_WORKER_EXIT_TIMEOUT)`) and returns a clone of `last_frame` (initialized to a 64x64 black `Bgra8` placeholder frame) with incremented `frame_index`. On `Spawn(sid)`, tears down any previous worker, spawns into `sid`, installs its `stdin` in `WindowsWorkerInputInjector`, and reads frames via `read_worker_message`.
      - Caches `WorkerMessage::DisplayLayout(monitors)` for `enumerate_monitors()`, computes 1-based `active_monitor_id = monitors.get(output).map(|m| m.monitor_id).unwrap_or((output as u32).saturating_add(1))` (matching `build_dxgi_monitor_list`, `build_live_media`, and Linux `WorkerCapturer`), forwards `(monitors, active_monitor_id)` to `layout_sink` (if set), and continues reading until a `WorkerMessage::Frame(frame)` arrives.
      - On worker stdout EOF / read error: tears down the failed worker, clears shared stdin, and repeats `last_frame` (or returns error if stopped), allowing automatic respawn on the next cycle.
    - `Drop` tears down any active worker cleanly (dropping shared `stdin` and invoking `terminator(WINDOWS_WORKER_EXIT_TIMEOUT)`).

### §2.2 Windows-Only Win32 WTS Spawner & Desktop Attachment (`#[cfg(target_os = "windows")]`)
Inside `crates/perigee-host/src/backends/windows_worker.rs`, guarded by `#[cfg(target_os = "windows")]` (every `unsafe` FFI block preceded by a `// SAFETY:` comment; zero `.unwrap()`/`.expect()`):
- `pub struct Win32WtsSpawner;` implementing `WindowsWorkerSpawner`:
  - `active_console_session_id`: calls `WTSGetActiveConsoleSessionId()`.
  - `spawn_worker`:
    - Queries the current process session via `ProcessIdToSessionId(GetCurrentProcessId(), &mut current_sid)`.
    - **Same-session path (`current_sid == session_id`):** spawns `&command.program` with `command.worker_args(output, codec)` via `std::process::Command` (`Stdio::piped()` stdin & stdout) so interactive `perigee-host --media follow-seat` testing in a user session works without `LocalSystem` privileges.
    - **Cross-session Session-0 path (`current_sid != session_id`):**
      1. Opens current process token (`OpenProcessToken`) and duplicates a primary token (`DuplicateTokenEx` with `SecurityIdentification`, `TokenPrimary`), then assigns `session_id` via `SetTokenInformation(..., TokenSessionId, ...)`.
      2. Creates two anonymous pipes (`CreatePipe` with `SECURITY_ATTRIBUTES { bInheritHandle: TRUE }`): stdin (`child_stdin_read`, `parent_stdin_write`) and stdout (`parent_stdout_read`, `child_stdout_write`), clearing `HANDLE_FLAG_INHERIT` on `parent_stdin_write` and `parent_stdout_read` via `SetHandleInformation`.
      3. Launches `CreateProcessAsUserW` with `lpDesktop = "WinSta0\\Default\0"`, `dwFlags = STARTF_USESTDHANDLES`, `hStdInput = child_stdin_read`, `hStdOutput = child_stdout_write`, `dwCreationFlags = CREATE_NO_WINDOW`, and `command.format_win32_command_line(output, codec)` as mutable UTF-16 command line.
      4. Closes child pipe ends in parent immediately; wraps `parent_stdin_write` and `parent_stdout_read` into `std::fs::File` via `FromRawHandle`; wraps `hProcess` in an RAII handle whose `terminator(timeout)` waits `WaitForSingleObject(hProcess, timeout_ms)` and calls `TerminateProcess(hProcess, 1)` + bounded wait if still alive. Zero handle leaks on any error path via RAII `OwnedHandle`.
- `pub fn sync_thread_to_input_desktop() -> Result<Option<String>>` (under `#[cfg(target_os = "windows")]`):
  - Calls `OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(...))` (wrapping `HDESK` in RAII guard calling `CloseDesktop`), queries the desktop name via `GetUserObjectInformationW(HANDLE(hdesk.0), UOI_NAME, ...)`, calls `SetThreadDesktop(hdesk)` so both DXGI capture and `SendInput` follow transitions between `WinSta0\Default` and `WinSta0\Winlogon` (lock screen / UAC prompts), and returns `Ok(Some(desktop_name))`.

### §2.3 Windows `capture-worker`, `HostSessionEngine::build_follow_seat_media`, and MSI Service (`BUG-0076`, `FEAT-0010`)
- `crates/perigee-host/src/host.rs`:
  - `worker_frame_budget_and_interval` and `prepare_worker_frame` (and their unit tests at `host.rs:2059, 2315`) are compiled under `#[cfg(any(target_os = "linux", target_os = "windows"))]` and reference `crate::backends::worker_pipe::WORKER_MAX_PIPE_FRAME_BYTES` (instead of Linux-only `crate::backends::worker::WORKER_MAX_PIPE_FRAME_BYTES`).
  - Under `#[cfg(target_os = "windows")]`, `HostTool::CaptureWorker { output, codec, .. }` implements the interactive-session worker loop:
    1. Creates shared `stop_flag = Arc::new(AtomicBool::new(false))` and `injector = Arc::new(WindowsSendInputInjector::new_live(1920, 1080))`.
    2. Spawns a dedicated stdin input thread that loops calling `worker_pipe::read_worker_input_event(&mut stdin)`:
       - `Ok(Some(event))`: calls `let _ = sync_thread_to_input_desktop();` and `let _ = injector.inject_input(&event);`.
       - `Ok(None)` or `Err(_)`: sets `stop_flag.store(true, Ordering::Release)` and calls `std::process::exit(0)` (matching Linux `watch_lifeline` so a blocked DXGI capture exits immediately on stdin EOF without writing any trailing ASCII line to the binary `PRF1` stdout pipe).
    3. Main capture loop (while `!stop_flag.load(Ordering::Acquire)`):
       - Calls `let _ = sync_thread_to_input_desktop();` and connects `WindowsDxgiCapturer::connect_live(*output)` (retrying with short sleep on transient desktop-switch error while `!stop_flag`).
       - Enumerates outputs via `enumerate_windows_outputs()`; computes 1-based `active_monitor_id = monitors.get(*output).map(|m| m.monitor_id).unwrap_or((*output as u32).saturating_add(1))`, updates `injector.set_output_layout(monitors.clone(), active_monitor_id)`, and writes `WireMessage::Topology(TopologyMessage::DisplayLayout { monitors })` to `stdout`.
       - Captures frames, updates `injector.set_screen_size(frame.width, frame.height)`, prepares via `prepare_worker_frame(&frame, *codec)?`, writes via `worker_pipe::write_worker_frame(&mut stdout, &prepared)`, flushes `stdout`, and paces to `frame_interval`.
       - On `capture_next_frame()` error (e.g., `DXGI_ERROR_ACCESS_LOST` across desktop switch `Default` ↔ `Winlogon`): re-attaches desktop via `sync_thread_to_input_desktop()` and reconnects `WindowsDxgiCapturer::connect_live(*output)` instead of terminating the worker immediately.
       - On stdout write/flush error (reader closed pipe): exits cleanly with `Ok("capture-worker: the reader closed the pipe".to_string())`; if the loop exits via `stop_flag`, calls `std::process::exit(0)` so `main.rs` never writes a stray line to the binary stdout pipe.
  - Updates `HOST_USAGE` to state `--media follow-seat` is supported on Linux (`seat0`) and Windows (WTS active console session).
- `crates/perigee-host/src/daemon.rs`:
  - Adds `#[cfg(target_os = "windows")] fn build_follow_seat_media(...) -> Result<SessionMedia>`: constructs `WindowsWorkerCapturer::new_with_spawner(WindowsWorkerCommand::current()?, output_index, Box::new(Win32WtsSpawner)).with_codec(codec)`, extracts `stopper` (`CaptureStop`) and `input_injector` (`Arc<dyn HostInputInjector>`), builds `Self::build_live_encoder(encoder_config, codec)?`, and returns `Ok((Box::new(worker), encoder, input_injector, None, Some(capture_stop)))`.
  - Updates `#[cfg(not(any(target_os = "linux", target_os = "windows")))] fn build_follow_seat_media` error message to `"follow-seat media is only implemented on Linux and Windows"`.
- `crates/perigee-host/src/lib.rs`: updates `MediaMode::FollowSeat` doc comment to describe both Linux (`seat0`) and Windows (active WTS console session).
- `packaging/windows/perigee.wxs`:
  - Updates `ServiceInstall` (`Id="PerigeeHostService"`, `Name="PerigeeHost"`): `Account="LocalSystem"`, `Arguments='--config-dir "[CommonAppDataFolder]Perigee" --media follow-seat --codec av1'`.
  - Adds an XML comment directly above `ServiceInstall` explaining the default loopback bind (`127.0.0.1:4433`) and how to override via `--interface <NAME>` / `--bind <ADDR>` or `PERIGEE_BIND_INTERFACE` / `PERIGEE_BIND_ADDR` (matching `packaging/linux/perigee-host.service:16-21` and `crates/perigee-host/src/host.rs:55,313`).
  - Removes `<Permission Domain="NT AUTHORITY" User="LocalService" GenericAll="yes" />` from `HostConfigDir` `<CreateFolder>`, keeping `SYSTEM` and `Administrators` `GenericAll="yes"`.
- `.rocket/components/perigee_host.toml`: adds `crates/perigee-host/src/backends/worker_pipe.rs` and `crates/perigee-host/src/backends/windows_worker.rs` to `files`.

---

## §3 Protocol Variant Audit & Bounded Async Unit-Test Waits (`perigee_protocol`, `perigee_host`, `perigee_client`, `TASK-0175`)

### §3.1 Pruned Dead Wire Variants (Pre-v1.0 Freeze)
Remove the following confirmed-dead variants and types from `crates/perigee-protocol/src/lib.rs`:
- `VideoCodec::H265` (remaining variants: `AV1`, `H264`, `RawBgra`).
- `AudioCodec::Pcm16Le` (remaining variant: `Opus`).
- `ControlMessage::SetTargetFps`, `ControlMessage::SetQuality`, `ControlMessage::KeepAlive`, and `pub enum ColorSubsampling` (remaining `ControlMessage` variants: `FrameAck`, `LossReport`, `BandwidthEstimate`, `Disconnect`).

### §3.2 Intentionally Retained Wire Variants (Documented in `crates/perigee-protocol/src/lib.rs`)
Keep and document in item docstrings why each non-pruned variant remains in the v1.0 wire schema:
- `VideoCodec::{AV1, H264, RawBgra}` — actively wired across Linux GStreamer, Windows Media Foundation, and stand-in/raw fallback.
- `TopologyMessage::{DisplayLayout, ResizeRequest, DisplayAdded, DisplayRemoved}` — `DisplayLayout` active; `ResizeRequest`/`DisplayAdded`/`DisplayRemoved` reserved for `FEAT-0008` (headless virtual display & client-native dynamic scaling).
- `AudioCodec::Opus` and `AudioDirection::{HostToClientSpeaker, ClientToHostMicrophone}` — reserved for `FEAT-0012` (duplex Opus audio).
- `ControlMessage::{FrameAck, LossReport, BandwidthEstimate, Disconnect}` — all 4 have active receiver handlers in `daemon.rs` and `session.rs`.
- `InputEvent::{MouseMove, MouseButton, MouseWheel, KeyEvent, TouchEvent, TextInput}` and `TouchPhase` — `TouchEvent` and `TextInput` already have host-side injection handlers in `windows.rs` and `macos.rs` and are retained for touch/IME input.

### §3.3 Workspace Callsite & Test Migration
- Disjoint-codec rejection tests (`crates/perigee-host/src/daemon.rs`, `crates/perigee-cli/tests/loopback.rs`, `crates/perigee-protocol/src/lib.rs`) replace `VideoCodec::H265` with `VideoCodec::RawBgra` against compressed `[AV1, H264]` host offers (disjoint on Linux, Windows, and macOS).
- Concurrent-session / handshake / MF unsupported-codec tests (`crates/perigee-host/src/lib.rs`, `crates/perigee-host/src/daemon.rs`, `crates/perigee-host/src/encoder_mf.rs`, `crates/perigee-client/src/decode.rs`, `crates/perigee-client/src/decode_mf.rs`, `crates/perigee-client/src/session.rs`) replace `VideoCodec::H265` with valid `VideoCodec::{H264, AV1, RawBgra}` assertions and remove the `VideoCodec::H265` match arm in `ClientVideoDecoder::decode`.
- `crates/perigee-host/src/backends/worker.rs` replaces `ControlMessage::KeepAlive` in its non-video message rejection test with `ControlMessage::Disconnect { reason: "test".to_string() }`.

### §3.4 Bounded Async Unit-Test Waits (`TASK-0175`)
- Wrap every remaining unbounded `.accept().await`, `server_task.await`, and `.recv_uni_message().await` in `crates/perigee-host/src/daemon.rs` (`test_serve_connection_rejects_non_hello_and_isolates_concurrent_sessions` and both `listener.accept().await` calls at `:3238` and `:3308` in `test_host_offered_video_codecs_and_negotiation_fallback`) in `tokio::time::timeout(Duration::from_secs(5), ...)` so test regressions fail fast instead of stalling CI runners.
- (`crates/perigee-host/src/lib.rs` and `crates/perigee-client/src/session.rs` already bound all `.recv().await` / `.changed().await` waits with `tokio::time::timeout` / `with_timeout`.)

---

## §4 Cross-Step Invariants & Ownership Boundaries

- **Dependency chain:**
  - `STEP 19AA` (`[PRE_GATE]: true`) establishes `worker_pipe.rs` and the 5 `windows` crate features in `Cargo.toml` with zero `Cargo.lock` changes.
  - `STEP 19AB` depends on `STEP 19AA` (`windows_worker.rs` uses `worker_pipe` and the new `windows` features).
  - `STEP 19AC` depends on `STEP 19AB` (`host.rs`, `daemon.rs`, `perigee.wxs` wire `WindowsWorkerCapturer` / `Win32WtsSpawner` / `sync_thread_to_input_desktop`).
  - `STEP 19AD` (`[PRE_GATE]: true`) bounds async waits in `daemon.rs` and migrates host/CLI test call sites off `VideoCodec::H265` and `ControlMessage::KeepAlive` so `STEP 19AE` can prune `perigee-protocol` cleanly without breaking any host or CLI target.
  - `STEP 19AE` depends on `STEP 19AD` (verifies zero remaining host/CLI references to pruned variants before deleting them from `perigee-protocol` and updating `perigee-client`).
- **Workspace Lint & Safety Invariants:** Zero `.unwrap()`/`.expect()` in non-test production code (`Cargo.toml:114-116`, `clippy.toml:1-2`); every `unsafe` Win32 FFI block requires an explicit `// SAFETY:` comment; `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --all-targets --locked` must pass at every step boundary.
- **Rocket Bench Invariant:** `.rocket/components/perigee_host.toml` stays a top-level `service_core` component (`perigee_core` / `perigee_cli` containment hierarchies untouched); `rktb --path . audit --strict` passes with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
- **Stage & Deferred Scope:** Nebulous stage remains `production` (`TASK-0233` `v0.1.0-rc1` cut deferred until client scaling and full headless access `FEAT-0008` are ready). `BUG-0076` remains open after Phase 19a because its macOS `_perigee` LaunchDaemon item belongs to `FEAT-0009` (Phase 20+) and cross-OS service onboarding CLI belongs to `FEAT-0011` (Phase 19b).

---

## §5 Nebulous Traceability

| Nebulous ID | Severity | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :---: | :--- | :--- |
| `BUG-0076` | `high` | `§1.1–§1.3`, `§2.1–§2.3` | `STEP 19AA`, `STEP 19AB`, `STEP 19AC`, `[USER] 19AF` (Windows `LocalSystem` WTS Session-0 complete; macOS plist deferred to `FEAT-0009`, bind CLI to `FEAT-0011`) |
| `FEAT-0010` | `high` | `§1.1–§1.3`, `§2.1–§2.3` | `STEP 19AA`, `STEP 19AB`, `STEP 19AC`, `[USER] 19AF` (Deliverable 4 WTS broker + live Windows verification) |
| `TASK-0175` | `low` | `§3.1–§3.4` | `STEP 19AD`, `STEP 19AE` (ready to close on Phase 19a review) |
| `BUG-0119`, `BUG-0124`, `TASK-0240` | `high` / `low` | `§4` | `[USER] 19AF` (carried from `[USER] 18CD`: confirm Linux/Windows/macOS CI + Clippy green) |
| `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `FEAT-0005` | `high` / `medium` | `§4` | `[USER] 19AF` (carried from `[USER] 18CD`: live Linux/Windows TUI & DXGI/MF/SendInput + Wayland verification) |
| `TASK-0233` | `medium` | `§4` | Deferred beyond Phase 19a (operator decision: RC waits for client scaling & full headless access `FEAT-0008`) |
