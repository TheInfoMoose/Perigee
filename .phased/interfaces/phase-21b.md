# Phase 21b Authoritative Interface Reference

**Phase goal:** Close all 3 Phase 21 review and live Windows 11 KVM VM blockers (`BUG-0143`, `BUG-0144`, `BUG-0145`) while staying in Nebulous stage `production` with zero `Cargo.toml`/`Cargo.lock`/`.rocket/` drift and zero COSMIC libraries — statically link the MSVC CRT on Windows release builds with automated PE32+ import verification (`packaging`), forward `FrameCapturer::apply_resize_request` end-to-end through `WindowsWorkerCapturer` and Windows `capture-worker` (`perigee_host`), and verify software decodeability before downgrading Linux VA-API hardware decoders on pre-decode stalls/errors (`perigee_client`).
**Scope:** `packaging` (`.github/workflows/release.yml`, `packaging/windows/package-windows.ps1`), `perigee_host` (`crates/perigee-host`), `perigee_client` (`crates/perigee-client`).

---

## §1 Shared Types & Data Structures

### §1.1 `perigee-host` Worker Pipe Resize Protocol (`crates/perigee-host/src/backends/worker_pipe.rs`, re-exported from `crates/perigee-host/src/backends/mod.rs`)

Unconditionally compiled (cross-platform) constants and message types:

```rust
/// 4-byte LE magic sentinel (`b"PRQ1"`) introducing a binary worker stdin resize request.
/// Strictly above `MAX_WIRE_FRAME_BYTES` and distinct from `0x7fff_ffff`.
pub(crate) const WORKER_RESIZE_REQUEST_MAGIC: u32 = 0x5052_5131;

/// Fixed byte length of the binary stdin resize request body following [`WORKER_RESIZE_REQUEST_MAGIC`]:
/// `request_id` (8) + `monitor_id` (4) + `width` (4) + `height` (4) + `scale_factor_bits` (4).
pub(crate) const WORKER_RESIZE_REQUEST_LEN: usize = 24;

/// 4-byte LE magic sentinel (`b"PRR1"`) introducing a binary worker stdout resize result.
/// Strictly above `MAX_WIRE_FRAME_BYTES` and distinct from `WORKER_RAW_FRAME_MAGIC`.
pub(crate) const WORKER_RESIZE_RESULT_MAGIC: u32 = 0x5052_5231;

/// Maximum UTF-8 error/reason byte length accepted in a `ResizeOutcome::Unsupported` pipe result.
pub const WORKER_MAX_RESIZE_REASON_BYTES: usize = 4096;

/// Dynamic display resize request forwarded from host broker to `capture-worker` over stdin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkerResizeRequest {
    pub request_id: u64,
    pub monitor_id: u32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
}

/// A decoded message received from a capture worker's stdin pipe.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerStdinMessage {
    Input(InputEvent),
    ResizeRequest(WorkerResizeRequest),
}

/// Outcome of a [`WorkerResizeRequest`] returned by `capture-worker` over stdout.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerResizeResult {
    pub request_id: u64,
    pub outcome: ResizeOutcome,
}

/// Extended stdout message enum (preserves existing `Frame` and `DisplayLayout` variants).
#[derive(Debug, Clone)]
pub enum WorkerMessage {
    Frame(CapturedFrame),
    DisplayLayout(Vec<MonitorInfo>),
    ResizeResult(WorkerResizeResult),
}
```

### §1.2 `perigee-host` Windows Broker & Worker Resize Coordination (`crates/perigee-host/src/backends/windows_worker.rs`, `crates/perigee-host/src/host.rs`)

Unconditionally compiled (cross-platform) constants and worker coordination types:

```rust
// crates/perigee-host/src/backends/windows_worker.rs
/// Maximum interleaved non-matching stdout messages (`Frame`, `DisplayLayout`, stale `ResizeResult`)
/// drained by `WindowsWorkerCapturer::apply_resize_request` before returning `ResizeOutcome::Unsupported`.
pub const WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES: usize = 128;

// crates/perigee-host/src/host.rs (cross-platform helper for Windows capture-worker & Linux unit tests)
/// Thread-safe latest-wins resize request slot with Condvar wakeup and stop notification,
/// decoupling the worker stdin reader thread from the main DXGI capture + stdout thread.
#[derive(Clone, Default)]
pub struct WorkerResizeQueue {
    // private Arc<(Mutex<...>, Condvar)>
}
```

### §1.3 `perigee-client` Pre-Decode Keyframe Cache on Linux `GstreamerVideoDecoder` (`crates/perigee-client/src/decode.rs`)

No new public types or changes to `GstDecodeBufferingAction` / `GstDecodeBufferingState` / `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` (all Phase 21 public symbols stay intact). Inside `#[cfg(target_os = "linux")] pub struct GstreamerVideoDecoder`:
- Private field `pending_initial_keyframe: Option<VideoFrameMessage>` (initialized to `None`, cleared on first decoded frame and inside `tear_down_pipeline()`).

---

## §2 Public Signatures & Error Contracts

### §2.1 `packaging` Windows Static CRT Linkage & PE32+ Import Verification (`.github/workflows/release.yml`, `packaging/windows/package-windows.ps1`)

1. **`.github/workflows/release.yml` (`build-release` job):**
   - Set target-prefixed Cargo env vars (never bare `RUSTFLAGS`) for the `Build LTO Optimized Release Binaries` step (or job `env:`):
     - `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: "-C target-feature=+crt-static"`
     - `CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS: "-C target-feature=+crt-static"`
   - Do not modify `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, or `.github/workflows/ci.yml`.
2. **`packaging/windows/package-windows.ps1`:**
   - Define `function Assert-StaticCrtImports` taking `[string]$BinaryPath` and invoke it for both `perigee-host.exe` and `perigee.exe` in `$BinDir` **before** staging `.zip` or building `.msi`.
   - Pure PowerShell PE32+ (`0x20B`) Import Directory parser (zero external tool dependencies like `dumpbin`/`llvm-objdump`, works identically on `windows-latest` x64 and `windows-11-arm` arm64):
     - Validates MZ (`0x5A4D`), PE\0\0 (`0x00004550`), PE32+ optional header magic (`0x020B`), and section headers.
     - Resolves DataDirectory[1] (Import Table) RVA to file offset via section table and reads every imported DLL name (NUL-terminated ASCII strings from `IMAGE_IMPORT_DESCRIPTOR.Name` entries until the all-zero terminator).
     - Fails (throws) if zero imported DLLs are parsed (preventing silent parser false-passes).
     - Fails (throws with the offending binary path and DLL list) if any imported DLL matches case-insensitively:
       - `^vcruntime140.*\.dll$`
       - `^msvcp140.*\.dll$`
       - `^concrt140.*\.dll$`
       - `^vccorlib140.*\.dll$`
       - `^api-ms-win-crt-.*\.dll$`
     - Logs a concise confirmation line naming the verified binary and imported DLL count when passing.

### §2.2 `perigee-host` Worker Pipe Framing (`crates/perigee-host/src/backends/worker_pipe.rs`, `backends/mod.rs`, `backends/worker.rs`)

- **New public functions (re-exported in `backends/mod.rs`):**
  ```rust
  pub fn write_worker_resize_request(writer: &mut impl Write, request: &WorkerResizeRequest) -> Result<()>
  pub fn read_worker_stdin_message(reader: &mut impl Read) -> Result<Option<WorkerStdinMessage>>
  pub fn write_worker_resize_result(writer: &mut impl Write, result: &WorkerResizeResult) -> Result<()>
  ```
- **Framing contracts:**
  1. `write_worker_resize_request`: writes `WORKER_RESIZE_REQUEST_MAGIC` (4 LE) + `request_id` (8 LE) + `monitor_id` (4 LE) + `width` (4 LE) + `height` (4 LE) + `scale_factor.to_bits()` (4 LE) and flushes `writer`.
  2. `read_worker_stdin_message`:
     - Clean EOF on byte 0 returns `Ok(None)`; retries `ErrorKind::Interrupted` on prefix read; partial prefix EOF returns `Err`.
     - If leading `u32` LE == `WORKER_RESIZE_REQUEST_MAGIC`, reads exact `WORKER_RESIZE_REQUEST_LEN` bytes and returns `Ok(Some(WorkerStdinMessage::ResizeRequest(...)))`.
     - Otherwise treats leading `u32` LE as postcard length `<= MAX_WIRE_FRAME_BYTES`, reads exact payload, decodes `WireMessage::Input(event)` -> `Ok(Some(WorkerStdinMessage::Input(event)))`, and rejects oversized lengths or non-`Input` `WireMessage` variants with `Err`.
     - Preserves existing `read_worker_input_event` contract unchanged (still rejects `WireMessage::Topology` and `WORKER_RESIZE_REQUEST_MAGIC`).
  3. `write_worker_resize_result`:
     - Writes `WORKER_RESIZE_RESULT_MAGIC` (4 LE) + `request_id` (8 LE) + `status_tag` (1 byte) + `body_len` (4 LE) + `body`, and flushes `writer`.
     - `ResizeOutcome::Applied(monitors)`: `status_tag = 0`, `body = perigee_protocol::encode_wire_message(&WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }))?`, validated `<= MAX_WIRE_FRAME_BYTES`.
     - `ResizeOutcome::Unsupported(reason)`: `status_tag = 1`, `body = reason.as_bytes()`, truncated safely on a UTF-8 char boundary (or rejected if exceeding `WORKER_MAX_RESIZE_REASON_BYTES`, choosing safe UTF-8 boundary truncation to `<= WORKER_MAX_RESIZE_REASON_BYTES` on write and rejecting `> WORKER_MAX_RESIZE_REASON_BYTES` on read so no oversized reason can crash the pipe).
  4. `read_worker_message`:
     - Recognizes `WORKER_RESIZE_RESULT_MAGIC`, reads `request_id` (8 LE), `status_tag` (1), `body_len` (4 LE):
       - `status_tag == 0`: rejects `body_len > MAX_WIRE_FRAME_BYTES`, decodes `WireMessage::Topology(TopologyMessage::DisplayLayout { monitors })` -> `Ok(WorkerMessage::ResizeResult(WorkerResizeResult { request_id, outcome: ResizeOutcome::Applied(monitors) }))`; rejects any other `WireMessage`.
       - `status_tag == 1`: rejects `body_len > WORKER_MAX_RESIZE_REASON_BYTES`, decodes UTF-8 `String::from_utf8` -> `Ok(WorkerMessage::ResizeResult(WorkerResizeResult { request_id, outcome: ResizeOutcome::Unsupported(reason) }))`.
       - Any other `status_tag` returns `Err`.
     - Existing `PRF1` raw frames, `WireMessage::Video`, and `WireMessage::Topology(DisplayLayout)` handling remains unchanged.
     - `read_worker_frame` continues rejecting non-`Frame` variants (including `ResizeResult`).
  5. Linux `WorkerCapturer` (`crates/perigee-host/src/backends/worker.rs`):
     - In the `read_message()` match loop, ignore any unexpected `WorkerMessage::ResizeResult(_)` (checking `self.is_stopped()` before continuing), preserving Linux follow-seat behavior cleanly.

### §2.3 `perigee-host` `WindowsWorkerCapturer::apply_resize_request` (`crates/perigee-host/src/backends/windows_worker.rs`)

- Implement `FrameCapturer::apply_resize_request(&mut self, monitor_id: u32, width: u32, height: u32, scale_factor: f32) -> Result<ResizeOutcome>` on `WindowsWorkerCapturer`:
  1. Validate/normalize via `validate_and_normalize_resize_request(width, height, scale_factor)?` (invalid dimensions return `Err`, preserving `WindowsDxgiCapturer` semantics).
  2. Lock `self.state`; if `self.stopper.is_stopped()`, call `self.teardown_worker(&mut state)` and return `Err` (`"windows capture worker stopped"`).
  3. If `state.current.is_none()`, return `Ok(ResizeOutcome::Unsupported(...))` without failing the session.
  4. Allocate monotonically incremented non-zero `request_id` on `CapturerState` (`next_resize_request_id`).
  5. Acquire `self.stdin`, write `WorkerResizeRequest { request_id, monitor_id, width, height, scale_factor: normalized_scale }` via `write_worker_resize_request`, and drop the `self.stdin` guard immediately before reading stdout:
     - If stdin is `None`: return `Ok(ResizeOutcome::Unsupported(...))`.
     - If write fails: clear `*stdin_guard = None`, drop stdin guard, call `self.teardown_worker(&mut state)`, and return `Ok(ResizeOutcome::Unsupported(...))`.
  6. Drain `running.reader` via `read_worker_message` up to `WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES` non-matching messages:
     - `Ok(WorkerMessage::Frame(mut frame))`: update `state.frame_counter`, `frame.frame_index`, `state.last_frame = frame`; check `stopper.is_stopped()`.
     - `Ok(WorkerMessage::DisplayLayout(monitors))`: if non-empty, update `self.monitors` and invoke `self.layout_sink` (same `active_monitor_id` lookup as `capture_next_frame`); check `stopper.is_stopped()`.
     - `Ok(WorkerMessage::ResizeResult(res))` with `res.request_id == request_id`:
       - If `ResizeOutcome::Applied(ref monitors)` and `!monitors.is_empty()`: update `*self.monitors.lock()` = `monitors.clone()` and invoke `self.layout_sink` if set (so `enumerate_monitors()` immediately reflects the resized layout and `daemon.rs` does not emit a duplicate `DisplayLayout`).
       - Return `Ok(res.outcome)`.
     - `Ok(WorkerMessage::ResizeResult(_stale))`: ignore stale/mismatched `request_id` and continue draining.
     - `Err(err)`: if `self.stopper.is_stopped()`, teardown and `bail!("windows capture worker stopped")`; else log warn, call `self.teardown_worker(&mut state)`, and return `Ok(ResizeOutcome::Unsupported(...))`.
     - If drain budget (`WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES`) is exceeded without a matching reply: log warn and return `Ok(ResizeOutcome::Unsupported(...))` without killing a healthy stream.
- In `WindowsWorkerCapturer::capture_next_frame`: handle `Ok(WorkerMessage::ResizeResult(_))` by checking `stopper.is_stopped()` and continuing the read loop.

### §2.4 `perigee-host` Windows `capture-worker` Resize Dispatch (`crates/perigee-host/src/host.rs`)

- Unconditionally compiled (cross-platform) public helpers in `crates/perigee-host/src/host.rs` (`pub mod host`, matching existing cross-platform helpers like `pub fn encode_captured_frame_ppm` so Linux/macOS/Windows `--all-targets` builds emit zero `dead_code` warnings without `#[allow(dead_code)]`):
  ```rust
  impl WorkerResizeQueue {
      pub fn new() -> Self
      pub fn push_latest(&self, req: WorkerResizeRequest) -> Option<WorkerResizeRequest>
      pub fn take(&self) -> Option<WorkerResizeRequest>
      pub fn wait_timeout(&self, timeout: Duration) -> Option<WorkerResizeRequest>
      pub fn notify_stop(&self)
  }

  pub fn handle_worker_resize_request(
      capturer: &mut impl FrameCapturer,
      request: &WorkerResizeRequest,
  ) -> WorkerResizeResult
  ```
  - `push_latest`: replaces any pending request with `req`, returning the superseded request (if any) and waking all waiters via `Condvar::notify_all()`.
  - `wait_timeout`: waits until a pending request exists, `notify_stop()` was called, or `timeout` elapses, returning `take()`.
  - `handle_worker_resize_request`: invokes `capturer.apply_resize_request(request.monitor_id, request.width, request.height, request.scale_factor)`; maps `Ok(outcome)` to `WorkerResizeResult { request_id: request.request_id, outcome }` and `Err(err)` to `WorkerResizeResult { request_id: request.request_id, outcome: ResizeOutcome::Unsupported(format!("{err:#}")) }` so invalid/failing resizes never crash the worker process.
- `#[cfg(target_os = "windows")] HostTool::CaptureWorker`:
  1. `_input_thread` reads stdin via `read_worker_stdin_message(&mut stdin)`:
     - `WorkerStdinMessage::Input(event)`: existing `sync_thread_to_input_desktop()` + `input_injector.inject_input(&event)`.
     - `WorkerStdinMessage::ResizeRequest(req)`: pushes onto `resize_queue.push_latest(req)` (never touches `capturer` or `stdout`).
     - `Ok(None)` / `Err(err)`: sets `stop_flag`, calls `resize_queue.notify_stop()`, exits `0`.
  2. Main thread exclusively owns `capturer` and `stdout`:
     - During `connect_live` retry sleeps (`250ms`) and capture-error reconnect sleep (`100ms`), loop until the full `250ms`/`100ms` deadline (or `stop_flag`) using `resize_queue.wait_timeout(remaining)` instead of raw `thread::sleep`, replying `ResizeOutcome::Unsupported("Windows capture worker is reconnecting to DXGI output".to_string())` via `write_worker_resize_result(&mut stdout, ...)` for any queued resize request (exiting cleanly if stdout is closed) while preserving the retry cadence.
     - Inside the active capture loop: before capturing each frame (and immediately on waking from `resize_queue.wait_timeout(remaining)` instead of raw `thread::sleep(remaining)`), drains any pending resize request via `resize_queue.take()`, calls `handle_worker_resize_request(&mut capturer, &req)`, updates `injector.set_output_layout(monitors.clone(), active_monitor_id)` when `ResizeOutcome::Applied(monitors)` is non-empty, and writes the result via `write_worker_resize_result(&mut stdout, &result)` (exiting cleanly if stdout is closed).

### §2.5 `perigee-client` Linux VA-API Verified Software Fallback Probe (`crates/perigee-client/src/decode.rs`)

- Inside `#[cfg(target_os = "linux")] impl GstreamerVideoDecoder`:
  - `tear_down_pipeline(&mut self)` clears `self.pending_initial_keyframe = None` in addition to shutting down `self.active` and resetting `self.buffering`.
  - Helper `try_software_fallback_probe(&mut self, current_frame: &VideoFrameMessage, cached_keyframe: Option<&VideoFrameMessage>, reason: &anyhow::Error, timeout: gst::ClockTime) -> Option<DecodedFrameSurface>`:
    1. Builds candidate keyframe order without mutating `self`: `current_frame` (if `current_frame.is_keyframe`), followed by `cached_keyframe` (if `Some(c)` and distinct from `current_frame`).
    2. For each candidate, constructs a fresh software `Self::new(self.codec, false)` and calls `sw_decoder.decode_once_with_timeout(candidate, timeout, true)`.
    3. On first `Ok(surface)`: logs warning (`from = self.element_name`, `to = sw_decoder.element_name`, `error = %reason`), calls `self.tear_down_pipeline()`, sets `sw_decoder.has_decoded_frame = true`, `sw_decoder.buffering.on_frame_decoded()`, `sw_decoder.pending_initial_keyframe = None`, assigns `*self = sw_decoder`, and returns `Some(surface)`.
    4. If no candidate decodes in software (or no software decoder can be created): returns `None` **without** modifying `self.element_name`.
  - In `VideoDecoder::decode_optional`:
    1. Before `decode_once_with_timeout`: if `!self.has_decoded_frame`, capture `cached_keyframe = if frame.is_keyframe { Some(frame.clone()) } else { self.pending_initial_keyframe.take() }`; else `None`.
    2. On `Ok(surface)`: set `self.has_decoded_frame = true`, `self.pending_initial_keyframe = None`, `self.buffering.on_frame_decoded()`, return `Ok(Some(surface))`.
    3. On `Err(DecodeError::TimeoutOrInput(err))`:
       - `BufferKeepPipeline`: restore `self.pending_initial_keyframe = cached_keyframe`, return `Ok(None)`.
       - `TearDownAndReportStall`: call `self.tear_down_pipeline()`, return `Err(stall_err)` (preserving `self.element_name`).
       - `TearDownAndFallbackToSoftware`: call `self.try_software_fallback_probe(frame, cached_keyframe.as_ref(), &stall_err, OPTIONAL_INITIAL_KEYFRAME_TIMEOUT)`:
         - `Some(surface)` -> return `Ok(Some(surface))`.
         - `None` -> call `self.tear_down_pipeline()` (preserving `self.element_name` = `vah264dec`/`vaav1dec`!) and return `Err(stall_err)`.
    4. On `Err(DecodeError::Pipeline(err))`:
       - If `is_hardware_decoder_element(self.element_name) && !self.has_decoded_frame && had_keyframe_before`:
         - If `let Some(surface) = self.try_software_fallback_probe(frame, cached_keyframe.as_ref(), &err, OPTIONAL_INITIAL_KEYFRAME_TIMEOUT)`: return `Ok(Some(surface))`.
       - Otherwise preserve `self.element_name` and return `Err(err)`.
  - In `VideoDecoder::decode`:
    - On `Ok(surface)`: clear `self.pending_initial_keyframe = None`.
    - In the pre-decode `should_fallback_to_software` branch (`Err(err)` when `is_hardware_decoder_element && !has_decoded_frame && frame.is_keyframe && err.is_pipeline_error()`): probe via `try_software_fallback_probe(frame, None, err.as_anyhow(), PULL_SAMPLE_TIMEOUT)` instead of calling `self.fallback_to_software` before probing, so a corrupt initial keyframe causing a pipeline error also preserves `vah264dec`/`vaav1dec` while a valid keyframe still falls back to software and returns `Ok(surface)` (preserving `test_gstreamer_av1_decoder_decode_fallback_gating`).
    - Keep `fallback_to_software` intact for `ensure_pipeline()` HW initialization failures (where the HW element itself cannot be created or reach Playing state).

---

## §3 Schemas, CLI Flags & User-Visible Strings

- No wire protocol (`perigee-protocol`) changes, no TOML/JSON schema changes, no CLI flag changes.
- `packaging/windows/package-windows.ps1` failure message on dynamic CRT detection must clearly include the binary name and offending DLL name(s) (e.g., `VCRUNTIME140.dll`).
- `GstreamerVideoDecoder::decode_optional` stall error message retains `"appsink"` and `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` (preserving existing test assertions and `LossReport` triggering).

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero Dependency, Protocol & `.rocket/` Drift:** `Cargo.toml`, `Cargo.lock`, `crates/perigee-protocol/*`, and `.rocket/*` remain untouched across Phase 21b. Zero COSMIC libraries. Zero bare `RUSTFLAGS` overrides.
2. **Thread & Pipe Serialization (`BUG-0144`):**
   - On the broker (`WindowsWorkerCapturer`), `self.stdin` mutex serializes `WindowsWorkerInputInjector::inject_input` and `WindowsWorkerCapturer::apply_resize_request` writes cleanly; `self.stdin` lock is never held while blocking on stdout reads.
   - On Windows `capture-worker` (`host.rs`), `_input_thread` exclusively reads stdin and pushes resize requests into `WorkerResizeQueue`; the main thread exclusively owns `WindowsDxgiCapturer` and `stdout`, preventing any interleaved stdout writes or unsynchronized DXGI access.
   - `read_worker_input_event` keeps its existing strict `WireMessage::Input`-only contract (existing test at `worker_pipe.rs:385-392` stays intact).
3. **Cross-Platform Compilation & Zero Clippy Warnings:** All new `worker_pipe` functions and `WorkerResizeQueue`/`handle_worker_resize_request` helpers compile unconditionally and are exercised by unit tests on Linux, producing zero `dead_code` or `unused_imports` warnings on Linux, Windows, and macOS under `--all-targets --locked -- -D warnings`.
4. **Hardware Decoder Preservation (`BUG-0030` / `BUG-0145`):** Neither corrupt/slice-less initial keyframes nor post-decode stalls/errors may ever permanently downgrade Linux `vah264dec` or `vaav1dec` to software; software fallback occurs only when a fresh software decoder actually decodes the current/cached initial keyframe (or when `ensure_pipeline` fails to instantiate/start the HW element itself).
5. **Nebulous Lifecycle Stage:** Stays in `production`. `production -> post_production` and `TASK-0233` (`v0.1.0-rc1`) remain held through Phase 23.
6. **Component Boundaries (`.rocket/`):**
   - `STEP 21BA`: `packaging` (`.github/workflows/release.yml`, `packaging/windows/package-windows.ps1`).
   - `STEP 21BB`: `perigee_host` (`crates/perigee-host/src/backends/{worker_pipe.rs,mod.rs,worker.rs,windows_worker.rs}`).
   - `STEP 21BC`: `perigee_host` (`crates/perigee-host/src/host.rs`).
   - `STEP 21BD`: `perigee_client` (`crates/perigee-client/src/decode.rs`).

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `BUG-0143` | `§2.1`, `§3`, `§4.1` | `STEP 21BA`, agent CI + clean Win11 KVM VM gate (`[USER] 21BE` pre-handoff) |
| `BUG-0144` | `§1.1`, `§1.2`, `§2.2`, `§2.3`, `§2.4`, `§4.2`, `§4.3` | `STEP 21BB`, `STEP 21BC`, agent Win11 KVM VM gate (`[USER] 21BE` pre-handoff) |
| `BUG-0145` | `§1.3`, `§2.5`, `§3`, `§4.4` | `STEP 21BD`, agent Win11 KVM VM gate (`[USER] 21BE` pre-handoff) |
| `FEAT-0008` | `§1.1`, `§1.2`, `§2.2`, `§2.3`, `§2.4` | `STEP 21BB`, `STEP 21BC`, agent Win11 KVM VM gate + `[USER] 21BE` |
| `FEAT-0010` | `§1.1`–`§1.3`, `§2.2`–`§2.5` | `STEP 21BB`, `STEP 21BC`, `STEP 21BD`, agent Win11 KVM VM gate + `[USER] 21BE` |
| `BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `BUG-0134`, `BUG-0135`, `BUG-0137`, `FEAT-0005`, `FEAT-0006` | Carried-over live physical hardware verification & closure from `[USER] 21C` (handed to operator only after agent CI + Win11 KVM VM pass) | `[USER] 21BE` (`USER_STEPS.md`) |
