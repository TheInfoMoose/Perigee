# Phase 17b Authoritative Interface Reference

**Phase goal:** Close all 7 Phase 17 review & Windows CI blockers (`BUG-0104`–`BUG-0110`) across `perigee-host` and `perigee-client` — fixing Windows `E0061`/`E0502`/`E0508` compile errors, gating non-live `virtual_desktop_bounds()` away from live `GetSystemMetrics`, implementing the `IMFMediaEventGenerator` async MFT event loop, preserving active MFT state across `MF_E_TRANSFORM_NEED_MORE_INPUT` via non-breaking `encode_optional`/`decode_optional` trait methods, fixing `CODECAPI_AVLowLatencyMode` ordering, guarding `ActivateObject` with RAII `ShutdownObject` in strict COM drop order, and reporting true `MFSampleExtension_CleanPoint` keyframes — so cross-platform CI (`ubuntu-latest`/`windows-latest`/`macos-latest`) and live Windows↔Linux verification (`[USER] 17BD`) can run cleanly.
**Scope:** `perigee_host` (`crates/perigee-host/src/{host.rs,backends/windows.rs,encoder.rs,encoder_mf.rs,daemon.rs}`), `perigee_client` (`crates/perigee-client/src/{decode.rs,decode_mf.rs,session.rs}`).

---

## §1 Shared Types, Constants & State Machines

### §1.1 Media Foundation Async Event Constants (Cross-Platform)
Defined as `pub` items inside already-public modules `crates/perigee-host/src/encoder_mf.rs` (`pub mod encoder_mf`) and `crates/perigee-client/src/decode_mf.rs` (`pub mod decode_mf`), unconditionally compiled on all OSes (avoiding `dead_code` lints on non-Windows targets while keeping cross-platform state-machine unit tests runnable everywhere):
- `pub const ME_TRANSFORM_NEED_INPUT: u32 = 601;`
- `pub const ME_TRANSFORM_HAVE_OUTPUT: u32 = 602;`
- `pub const ME_TRANSFORM_DRAIN_COMPLETE: u32 = 603;`
- `pub const ME_TRANSFORM_MARKER: u32 = 604;`
- `pub const MF_E_NO_EVENTS_AVAILABLE_RAW: i32 = 0xC00D_3E80_u32 as i32;`
- `pub const MAX_MF_ASYNC_EVENT_POLLS: usize = 64;`

### §1.2 Host Encoder Async & Step-Outcome Types (`crates/perigee-host/src/encoder_mf.rs`)
Compiled unconditionally as `pub` items inside `pub mod encoder_mf`:
```rust
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MfAsyncEventState {
    pub pending_need_input: usize,
    pub pending_have_output: usize,
    pub drain_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MfEncodeStepOutcome {
    Produced { payload: Vec<u8>, is_keyframe: bool },
    NeedMoreInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfWorkerDisposition {
    KeepActive,
    FallbackToSoftware,
    ResetActive,
}
```
- Preserves all Phase 17 public types & re-exports (`MfBackendKind`, `MfEncoderCandidate`, `MediaFoundationVideoEncoder`, `select_mf_encoder_candidate`, `available_mf_encoder_codecs`).

### §1.3 Client Decoder Async & Step-Outcome Types (`crates/perigee-client/src/decode_mf.rs`)
Compiled unconditionally as `pub` items inside `pub mod decode_mf`:
```rust
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MfDecoderAsyncEventState {
    pub pending_need_input: usize,
    pub pending_have_output: usize,
    pub drain_complete: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MfDecodeStepOutcome {
    Produced(DecodedFrameSurface),
    NeedMoreInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfDecoderWorkerDisposition {
    KeepActive,
    FallbackToSoftware,
    ResetActive,
}
```
- Preserves all Phase 17 public types & re-exports (`MfDecoderBackendKind`, `MfDecoderCandidate`, `MediaFoundationVideoDecoder`, `nv12_to_bgra8`, `select_mf_decoder_candidate`, `available_mf_decoder_codecs`).

### §1.4 Windows DXGI Frame Guard (`crates/perigee-host/src/backends/windows.rs`, `#[cfg(target_os = "windows")]`)
- `struct DxgiFrameGuard` (no lifetime parameter) owns a cloned COM handle:
  ```rust
  struct DxgiFrameGuard {
      duplication: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
  }
  ```
  matching the fully-qualified `windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication` path already used in `backends/windows.rs`, eliminating `E0502` borrow conflicts with `session.ensure_staging_texture(&tex_desc)?` and `session.last_frame = Some(...)`.

---

## §2 Public Signatures & Behavioral Contracts

### §2.1 Windows Host Snapshot, DXGI Borrow Fix & Non-Live Virtual Desktop Bounds (`host.rs`, `backends/windows.rs`)
- `crates/perigee-host/src/host.rs` (`pub mod host`):
  ```rust
  pub fn encode_captured_frame_ppm(frame: &CapturedFrame) -> Result<Vec<u8>>
  ```
  - Delegates to `crate::encode_ppm(frame.width, frame.height, frame.stride, frame.pixel_format, &frame.data)`.
  - Both `#[cfg(target_os = "linux")]` and `#[cfg(target_os = "windows")]` `HostTool::Snapshot` arms in `run_host_tool` MUST call `encode_captured_frame_ppm(&frame)?` (fixing `BUG-0104` `E0061` and guaranteeing compile-time signature parity across OSes without `dead_code` warnings on macOS).
- `crates/perigee-host/src/backends/windows.rs`:
  - `WindowsDxgiCapturer::capture_live_frame` (`#[cfg(target_os = "windows")]`):
    - Initializes `_frame_guard = DxgiFrameGuard { duplication: session.duplication.clone() }` immediately after `AcquireNextFrame` succeeds so `ReleaseFrame()` is guaranteed on every early `?` exit and at scope exit without borrowing `*session`.
    - Scopes `D3d11MapGuard` inside an inner block covering `Map` -> `copy_dxgi_staging_rows` so `Unmap` completes before writing `session.last_frame = Some(...)` and before `DxgiFrameGuard` drops (`ReleaseFrame`).
  - `WindowsSendInputInjector::virtual_desktop_bounds(&self) -> Win32VirtualDesktopBounds`:
    - Precedence order:
      1. Installed `output_layout.virtual_desktop` or `compute_win32_virtual_desktop_bounds(&layout.monitors)`.
      2. **Only when `self.live_injection_enabled == true`** (and `#[cfg(target_os = "windows")]`): query live `GetSystemMetrics(SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN)` when `width > 0 && height > 0`.
      3. Deterministic fallback: `Win32VirtualDesktopBounds { origin_x: 0, origin_y: 0, width: self.screen_width.load(Ordering::Relaxed).max(1), height: self.screen_height.load(Ordering::Relaxed).max(1) }`.
    - Non-live `WindowsSendInputInjector::new(w, h)` (`live_injection_enabled == false`) MUST NEVER query live OS `GetSystemMetrics` (`BUG-0107`).

### §2.2 Non-Breaking Optional-Output Media Traits (`encoder.rs`, `decode.rs`)
- `crates/perigee-host/src/encoder.rs`:
  ```rust
  pub trait VideoEncoder: Send + Sync {
      fn encode(&mut self, frame: &CapturedFrame, force_keyframe: bool) -> Result<VideoFrameMessage>;
      fn encode_optional(
          &mut self,
          frame: &CapturedFrame,
          force_keyframe: bool,
      ) -> Result<Option<VideoFrameMessage>> {
          self.encode(frame, force_keyframe).map(Some)
      }
      fn update_bitrate(&mut self, target_bitrate_kbps: u32) -> Result<()>;
      fn update_framerate(&mut self, target_fps: u32) -> Result<()>;
  }
  ```
  - Existing `VideoEncoder` implementations (`RawVideoEncoder`, `GstreamerVideoEncoder`, `GstreamerAv1Encoder`, and test doubles) inherit `encode_optional` without modification.
- `crates/perigee-client/src/decode.rs`:
  ```rust
  pub trait VideoDecoder: Send {
      fn decode(&mut self, frame: &VideoFrameMessage) -> Result<DecodedFrameSurface>;
      fn decode_optional(
          &mut self,
          frame: &VideoFrameMessage,
      ) -> Result<Option<DecodedFrameSurface>> {
          self.decode(frame).map(Some)
      }
  }
  ```
  - `ClientVideoDecoder` overrides `decode_optional` to delegate `VideoCodec::AV1` and `VideoCodec::H264` to `MediaFoundationVideoDecoder::decode_optional` on Windows, while preserving `decode` behavior for `RawBgra`, Linux GStreamer, and unsupported codecs.

### §2.3 Host Media Foundation Encoder Contract (`encoder_mf.rs`, `daemon.rs`)
- Pure-Rust `pub` helpers in `encoder_mf.rs` (unconditionally compiled):
  ```rust
  impl MfAsyncEventState {
      pub fn record_event(&mut self, event_type: u32)
      pub fn consume_need_input(&mut self) -> bool
      pub fn consume_have_output(&mut self) -> bool
  }
  pub fn classify_mf_encode_error(
      allow_hardware: bool,
      active_is_hardware: bool,
      is_need_more_input: bool,
  ) -> MfWorkerDisposition
  pub fn resolve_mf_clean_point(clean_point_attr: Option<u32>) -> bool
  ```
  - `record_event`: increments `pending_need_input` on `ME_TRANSFORM_NEED_INPUT`, increments `pending_have_output` on `ME_TRANSFORM_HAVE_OUTPUT`, sets `drain_complete = true` on `ME_TRANSFORM_DRAIN_COMPLETE`, ignores `ME_TRANSFORM_MARKER` and unknown informational events.
  - `classify_mf_encode_error`: returns `KeepActive` when `is_need_more_input` is `true` (never drops `*active`, never triggers HW->SW fallback); otherwise returns `FallbackToSoftware` when `allow_hardware && active_is_hardware`, else `ResetActive`.
  - `resolve_mf_clean_point`: returns `matches!(clean_point_attr, Some(v) if v != 0)` (missing attribute -> `false`; never fabricates `true`).
- Windows COM/MFT behavior (`#[cfg(target_os = "windows")] mod win_mf`):
  1. **RAII `ShutdownObject` & strict COM drop order (`BUG-0110`):**
     - Define `struct ActivateShutdownGuard { activate: IMFActivate, armed: bool }` whose `Drop` calls `unsafe { let _ = self.activate.ShutdownObject(); }` if `self.armed`.
     - In `activate_and_configure`, construct `let mut activate_guard = ActivateShutdownGuard { activate: item.activate, armed: false };` **before** calling `ActivateObject()`, invoke `let transform: IMFTransform = unsafe { activate_guard.activate.ActivateObject() }?;`, and immediately set `activate_guard.armed = true`.
     - On any early `?` error, Rust's LIFO drop order releases `codec_api`, `event_gen`, and `transform` **before** `activate_guard` drops and calls `ShutdownObject()`.
     - On `Ok(...)`, move the armed `activate_guard` into `ActiveMft` as the **last** COM field (declared strictly after `codec_api`, `event_gen`, and `transform`). `ActiveMft::drop` ONLY sends `MFT_MESSAGE_NOTIFY_END_OF_STREAM` and `MFT_MESSAGE_COMMAND_FLUSH` (does NOT call `ShutdownObject()` directly), so Rust's field drop order releases `codec_api`, `event_gen`, and `transform` **before** `activate_guard::drop` calls `ShutdownObject()` on the success teardown path as well.
  2. **Async detection & unlock (`BUG-0108`):** Query `MF_TRANSFORM_ASYNC` via `transform.GetAttributes()`. When non-zero: require `attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?` AND `transform.cast::<IMFMediaEventGenerator>()?` (failing candidate cleanly if either fails so `activate_guard` calls `ShutdownObject`). When zero: run direct sync `ProcessInput`/`ProcessOutput`.
  3. **`ICodecAPI` ordering (`BUG-0109`):** Query `transform.cast::<ICodecAPI>()` and apply `CODECAPI_AVLowLatencyMode = true`, `CODECAPI_AVEncCommonRateControlMode = eAVEncCommonRateControlMode_CBR`, and `CODECAPI_AVEncCommonMeanBitRate` **before** calling `SetOutputType` and `SetInputType`.
  4. **Array destructuring (`BUG-0105`):** In `ProcessOutput`, destructure `let [out_buf] = out_buffers;` before `ManuallyDrop::into_inner(out_buf.pSample)` and `ManuallyDrop::into_inner(out_buf.pEvents)`.
  5. **Async event-driven loop (`BUG-0108`):**
     - Before `ProcessInput`: drain queued events via `GetEvent(MF_EVENT_FLAG_NO_WAIT)` (stopping on `err.code().0 == MF_E_NO_EVENTS_AVAILABLE_RAW`); while `!event_state.consume_need_input()` (bounded by `MAX_MF_ASYNC_EVENT_POLLS`), if `event_state.consume_have_output()` pull and stash the produced sample in `pending_outputs: VecDeque<(Vec<u8>, bool)>`, else wait via `GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())`, checking `event.GetStatus()?.ok()?` and recording `event.GetType()?`.
     - After `ProcessInput`: if `pending_outputs.pop_front()` has a sample, return `Ok(MfEncodeStepOutcome::Produced { .. })`; otherwise poll events (bounded by `MAX_MF_ASYNC_EVENT_POLLS`):
       - When `event_state.consume_have_output()`: call `ProcessOutput`; on `Ok(sample)` return `Produced`; on `MF_E_TRANSFORM_STREAM_CHANGE` renegotiate output type (`GetOutputAvailableType` + `SetOutputType`) and continue waiting for the next event.
       - When `event_state.pending_need_input > 0` (after a non-blocking drain confirms no `METransformHaveOutput` is queued): return `Ok(MfEncodeStepOutcome::NeedMoreInput)` (preserving `pending_need_input` for the next call).
       - Otherwise wait on `GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())`.
  6. **Buffering preservation (`BUG-0109`):** Both sync `MF_E_TRANSFORM_NEED_MORE_INPUT` and async `NeedMoreInput` return `Ok(MfEncodeStepOutcome::NeedMoreInput)` without dropping `*active` or disabling `*allow_hardware`. `encode_on_worker` retains `pending_keyframe = true` if `need_keyframe` was set on a buffered frame, does NOT increment `frame_counter`, and returns `Ok(None)` from `encode_optional`. If a newly opened software-fallback MFT or keyframe-reopen MFT returns `Ok(MfEncodeStepOutcome::NeedMoreInput)`, `encode_on_worker` MUST persist that newly opened MFT into `*active` (keeping `pending_keyframe = true`) before returning `Ok(None)`. `MediaFoundationVideoEncoder::encode` calls `encode_optional` and maps `Ok(None)` to a contextual `Err` without dropping `*active`.
  7. **True keyframe reporting (`BUG-0110`):** `extract_sample_payload(sample: &IMFSample)` returns `resolve_mf_clean_point(unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.ok())`. Never OR `is_keyframe || need_keyframe`. If `need_keyframe && !is_keyframe` on a produced frame, reopen `ActiveMft` once and re-encode (mirroring `encoder_gst.rs`), persisting the reopened MFT into `*active` and reporting the real `CleanPoint` flag of the emitted sample (or returning `Ok(None)` with `pending_keyframe = true` if the reopened MFT buffers).
- `crates/perigee-host/src/daemon.rs`:
  - `HostSessionEngine::run_capture_loop_with_video` invokes `encoder.encode_optional(&captured_frame, need_keyframe)`:
    - `Ok(Some(video_msg))` -> sends video frame and updates `screen_sink` (unchanged).
    - `Ok(None)` -> logs `debug!` and continues to next capture tick without logging `error!` or terminating the session.
    - `Err(e)` -> logs `error!` (unchanged).

### §2.4 Client Media Foundation Decoder Contract (`decode_mf.rs`, `decode.rs`, `session.rs`)
- Pure-Rust `pub` helpers in `decode_mf.rs` (unconditionally compiled):
  ```rust
  impl MfDecoderAsyncEventState {
      pub fn record_event(&mut self, event_type: u32)
      pub fn consume_need_input(&mut self) -> bool
      pub fn consume_have_output(&mut self) -> bool
  }
  pub fn classify_mf_decode_error(
      allow_hardware: bool,
      has_decoded_frame: bool,
      frame_is_keyframe: bool,
      active_is_hardware: bool,
      is_need_more_input: bool,
  ) -> MfDecoderWorkerDisposition
  ```
  - `classify_mf_decode_error`: returns `KeepActive` when `is_need_more_input` is `true` (never drops `*active`, never triggers HW->SW fallback); otherwise returns `FallbackToSoftware` when `allow_hardware && !has_decoded_frame && frame_is_keyframe && active_is_hardware`, else `ResetActive`.
- Windows COM/MFT behavior (`#[cfg(target_os = "windows")] mod win_mf`):
  1. **RAII `ShutdownObject` & strict COM drop order (`BUG-0110`):** Same `ActivateShutdownGuard { activate: IMFActivate, armed: bool }` pattern as §2.3 item 1: constructed unarmed before `ActivateObject()`, armed immediately on `Ok`, moved as the **last** COM field into `ActiveDecoderMft` (after `event_gen` and `transform`), with `ActiveDecoderMft::drop` only sending `MFT_MESSAGE_NOTIFY_END_OF_STREAM` + `MFT_MESSAGE_COMMAND_FLUSH` so `event_gen`/`transform` drop strictly before `ShutdownObject()` on both success and error paths.
  2. **Async detection & unlock (`BUG-0108`):** Query `MF_TRANSFORM_ASYNC`; when non-zero, require `MF_TRANSFORM_ASYNC_UNLOCK = 1` and `transform.cast::<IMFMediaEventGenerator>()?`. Keep `CODECAPI_AVLowLatencyMode = true` before `SetInputType` / `select_nv12_output_type`.
  3. **Array destructuring (`BUG-0105`):** Destructure `let [out_buf] = out_buffers;` before `ManuallyDrop::into_inner(out_buf.pSample)` / `out_buf.pEvents`.
  4. **Async event-driven loop + stream change (`BUG-0108`):** Mirrors §2.3 item 5 (`GetEvent` blocking + `MF_EVENT_FLAG_NO_WAIT` drain, `pending_outputs: VecDeque<DecodedFrameSurface>` stash when freeing output slots before `ProcessInput`). On `MF_E_TRANSFORM_STREAM_CHANGE`, call `select_nv12_output_type` + `read_output_geometry` and update `self.width`/`self.height`/`self.stride`: in sync mode retry `ProcessOutput` immediately; in async mode continue the event loop for the next `METransformHaveOutput` / `METransformNeedInput`.
  5. **Buffering preservation (`BUG-0109`):** Both sync `MF_E_TRANSFORM_NEED_MORE_INPUT` and async `NeedMoreInput` return `Ok(MfDecodeStepOutcome::NeedMoreInput)` -> `decode_optional` returns `Ok(None)` without dropping `*active` or disabling `*allow_hardware`. If a newly opened software-fallback decoder MFT returns `Ok(MfDecodeStepOutcome::NeedMoreInput)`, `decode_on_worker` MUST persist it into `*active` (keeping `*has_decoded_frame = false`) before returning `Ok(None)`. `MediaFoundationVideoDecoder::decode` calls `decode_optional` and maps `Ok(None)` to a contextual `Err` without dropping `*active`.
- `crates/perigee-client/src/session.rs`:
  - `ClientSessionPipeline::demux_loop` is generic over `D: VideoDecoder + Default + 'static` (production calls `ClientVideoDecoder`; unit tests may inject a buffering mock decoder via a private `#[cfg(test)]` helper) and invokes `decoder.decode_optional(&frame)`:
    - `Ok(Some(surface))` -> sends to `video_tx`, updates metrics, sends `FrameAck` (unchanged).
    - `Ok(None)` -> logs `debug!` and `continue`s without sending `LossReport` and without sending `FrameAck`.
    - `Err(e)` -> logs `warn!` and sends `LossReport` (unchanged).

---

## §3 Schemas, CLI Flags & User-Visible Strings

- No CLI flags, config schemas, or `postcard` wire formats change in Phase 17b.
- `MediaFoundationVideoEncoder::encode` (single-frame non-optional API) error string on buffered `Ok(None)`: contains `"MF_E_TRANSFORM_NEED_MORE_INPUT"`.
- `MediaFoundationVideoDecoder::decode` (single-frame non-optional API) error string on buffered `Ok(None)`: contains `"MF_E_TRANSFORM_NEED_MORE_INPUT"`.

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero manifest or lockfile drift:** Phase 17b makes zero changes to `Cargo.toml`, crate `Cargo.toml` files, or `Cargo.lock`; all required `windows = "0.62.2"` features (`Win32_Media_MediaFoundation`, `Win32_System_Com`, `Win32_System_Variant`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Direct3D11`, etc.) are already enabled.
2. **Zero `.rocket/` changes:** No files are added or removed across `perigee_host` or `perigee_client`; `.rocket/` manifests remain intact (`rktb --path . audit --strict` passes with zero errors and zero `HierarchyDrift` warnings).
3. **FFI safety & COM drop order:** Every `unsafe` block MUST carry a `// SAFETY:` comment. COM teardown order (`ICodecAPI`/`IMFMediaEventGenerator`/`IMFTransform` dropped strictly before `ActivateShutdownGuard` calls `IMFActivate::ShutdownObject()`, and all COM objects dropped before `MFShutdown()`/`CoUninitialize()`) MUST hold on both success and error paths.
4. **Backwards compatibility & zero `dead_code` lints:** Existing `VideoEncoder::encode`, `VideoDecoder::decode`, `ClientVideoDecoder::decode`, `GstreamerVideoEncoder`, `GstreamerVideoDecoder`, `RawVideoEncoder`, and all Phase 1–17 unit/loopback tests MUST keep compiling and passing unchanged. Cross-platform helper items in `pub mod host`, `pub mod encoder_mf`, and `pub mod decode_mf` are declared `pub` so Linux/macOS/Windows builds emit zero `dead_code` warnings under `-D warnings`.
5. **Backlog boundary:** `BUG-0111` (DXGI `tex_desc.Format` / recovery cache) and `BUG-0112` (off-by-one periodic keyframe modulo) remain in `backlog` and are NOT modified in Phase 17b.

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `BUG-0104` (Windows `E0061` `encode_ppm` arity in `host.rs:912`) | `§2.1` | `STEP 17BA`, `[USER] 17BD` |
| `BUG-0106` (Windows `E0502` `DxgiFrameGuard` borrow in `windows.rs:1272,1293,1338`) | `§1.4`, `§2.1` | `STEP 17BA`, `[USER] 17BD` |
| `BUG-0107` (Windows test failure: non-live `virtual_desktop_bounds()` calls `GetSystemMetrics`) | `§2.1` | `STEP 17BA`, `[USER] 17BD` |
| `BUG-0105` (Windows `E0508` `[MFT_OUTPUT_DATA_BUFFER; 1]` in `encoder_mf.rs` & `decode_mf.rs`) | `§2.3`, `§2.4` | `STEP 17BB`, `STEP 17BC`, `[USER] 17BD` |
| `BUG-0108` (MF async MFTs driven synchronously without `IMFMediaEventGenerator`) | `§1.1`, `§1.2`, `§1.3`, `§2.3`, `§2.4` | `STEP 17BB`, `STEP 17BC`, `[USER] 17BD` |
| `BUG-0109` (MF `MF_E_TRANSFORM_NEED_MORE_INPUT` tears down `*active`; `CODECAPI_AVLowLatencyMode` order) | `§1.2`, `§1.3`, `§2.2`, `§2.3`, `§2.4`, `§3` | `STEP 17BB`, `STEP 17BC`, `[USER] 17BD` |
| `BUG-0110` (MF `activate_and_configure` leaks MFT on error; `encoder_mf` fabricates `is_keyframe`) | `§2.3`, `§2.4`, `§4` | `STEP 17BB`, `STEP 17BC`, `[USER] 17BD` |
| `FEAT-0010`, `BUG-0097`, `BUG-0098`, `TASK-0067` (CI green + live Windows↔Linux + Wayland sign-off) | `§1`–`§4` | `STEP 17BA`, `STEP 17BB`, `STEP 17BC`, `[USER] 17BD` |
