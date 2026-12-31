# Phase 21 Authoritative Interface Reference

**Phase goal:** Eliminate the live Windows Media Foundation H.264 -> Linux `vah264dec` mid-stream decode stall (frames 1–3 / post-resize 8–10 decoding before locking into a 2 s timeout loop) so sustained Windows↔Linux H.264 streaming and dynamic native-scaling resize run cleanly with zero `Cargo.toml`/`Cargo.lock` drift and zero COSMIC libraries.
**Scope:** `perigee_host` (`crates/perigee-host`), `perigee_client` (`crates/perigee-client`), `perigee_cli` integration tests (`crates/perigee-cli/tests/loopback.rs`).

---

## §1 Shared Types & Data Structures

### §1.1 `perigee-host` H.264 Zero-Reorder Baseline Constants & Annex-B Parameter-Set Cache (`crates/perigee-host/src/encoder_mf.rs`)

Unconditionally compiled (cross-platform) constants and cache type exported from `perigee_host::encoder_mf`:

```rust
/// H.264 Baseline profile identifier (`eAVEncH264VProfile_Base` = 66).
pub const H264_BASELINE_PROFILE_ID: u32 = 66;

/// Default B-picture count forced on Media Foundation H.264 encoders for zero-reorder low latency.
pub const H264_ZERO_B_PICTURE_COUNT: u32 = 0;

/// Caches Annex-B H.264 SPS (NAL type 7) and PPS (NAL type 8) parameter sets extracted from
/// encoded access units and prepends missing parameter sets onto mid-stream keyframe / IDR
/// access units so decoders always receive self-contained IDR recovery frames.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct H264AnnexBParamSetCache {
    // private fields
}
```

### §1.2 `perigee-client` GStreamer Bounded Buffering State & Action (`crates/perigee-client/src/decode.rs`, re-exported via `pub use decode::*;` in `crates/perigee-client/src/lib.rs`)

Unconditionally compiled (cross-platform) constants, enum, and state tracker:

```rust
/// Maximum consecutive non-error empty `appsink` pulls tolerated by `GstreamerVideoDecoder::decode_optional`
/// before tearing down the pipeline and reporting a stall (triggering `ControlMessage::LossReport`).
pub const MAX_GST_CONSECUTIVE_BUFFERED_FRAMES: u32 = 6;

/// Decision returned by [`GstDecodeBufferingState::on_non_error_timeout`] when `appsink` yields
/// no sample within the optional pull window and the GStreamer bus reports no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GstDecodeBufferingAction {
    /// Keep the active pipeline alive (`h264parse` SPS/PPS and decoder DPB intact) and return `Ok(None)`.
    BufferKeepPipeline,
    /// Consecutive empty pulls exceeded `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES`: tear down the
    /// pipeline, preserve the current decoder element (e.g., post-decode `vah264dec`/`vaav1dec`
    /// or pre-keyframe orphan frames), and return `Err` so `ClientSessionPipeline` sends `LossReport`.
    TearDownAndReportStall,
    /// Consecutive empty pulls exceeded `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` before any frame
    /// decoded on a hardware decoder after receiving a keyframe: tear down and switch to software.
    TearDownAndFallbackToSoftware,
}

/// Tracks bounded non-error buffering state and pre-decode keyframe history across
/// `GstreamerVideoDecoder::decode_optional` calls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GstDecodeBufferingState {
    // private fields
}
```

---

## §2 Public Signatures & Error Contracts

### §2.1 `perigee-host` Windows MF H.264 Zero-Reorder Baseline & Annex-B SPS/PPS Prepending (`crates/perigee-host/src/encoder_mf.rs`)

- Unconditionally compiled (cross-platform) helper & cache methods:
  ```rust
  /// Returns `Some(H264_BASELINE_PROFILE_ID)` for `VideoCodec::H264` and `None` for other codecs.
  pub fn mf_h264_zero_reorder_profile(codec: VideoCodec) -> Option<u32>

  impl H264AnnexBParamSetCache {
      pub fn new() -> Self
      pub fn clear(&mut self)
      pub fn has_sps(&self) -> bool
      pub fn has_pps(&self) -> bool
      pub fn process_access_unit(&mut self, payload: Vec<u8>, is_keyframe: bool) -> Vec<u8>
  }
  ```
- **Annex-B parsing & caching contract (`process_access_unit`):**
  1. Scan `payload` for both 4-byte (`00 00 00 01`) and 3-byte (`00 00 01`) Annex-B start codes. Always test the 4-byte start code before the 3-byte start code at any position so the leading `0x00` of a 4-byte start code is never left attached to the preceding NAL unit. Emulation-prevention sequences (`00 00 03`) are not start codes and must never split a NAL unit. If a start code has no following NAL header byte, ignore it safely without panicking.
  2. Identify NAL unit types via `header_byte & 0x1F`: SPS = `7`, PPS = `8`, IDR slice = `5`, AUD = `9`.
  3. If the access unit contains one or more SPS (`7`) NAL units, replace the cached SPS bytes with the SPS NAL unit slice(s) (including start codes) from this access unit. If it contains one or more PPS (`8`) NAL units, replace the cached PPS bytes with the PPS NAL unit slice(s) from this access unit.
  4. If `!is_keyframe` and the access unit contains no IDR slice (`5`), return `payload` unmodified (never bloat non-IDR P-frames).
  5. When `is_keyframe` or the access unit contains an IDR slice (`5`):
     - If the access unit already contains both SPS and PPS, or if none of the missing parameter set(s) are cached yet, return `payload` unmodified (zero duplication).
     - Compute the leading-AUD insertion offset: immediately after any contiguous leading AUD (`9`) NAL unit(s) at the start of the access unit, else offset `0`.
     - If both SPS and PPS are missing: insert `[cached_sps][cached_pps]` (whichever are cached) at the leading-AUD insertion offset so output order is `[AUD?][SPS][PPS][rest]`.
     - If only SPS is missing (PPS present): insert `[cached_sps]` at the leading-AUD insertion offset so SPS precedes PPS.
     - If only PPS is missing (SPS present): insert `[cached_pps]` immediately after the end of the last SPS NAL unit in the access unit so SPS precedes PPS.
  6. If `payload` is empty or contains no Annex-B start codes, return `payload` unmodified without panicking.
- **Windows Media Foundation wiring (`#[cfg(target_os = "windows")] mod win_mf` in `encoder_mf.rs`):**
  1. Import `CODECAPI_AVEncMPVDefaultBPictureCount`, `MF_MT_MPEG2_PROFILE`, and `eAVEncH264VProfile_Base` from `windows::Win32::Media::MediaFoundation` inside `mod win_mf` (all present in locked `windows = "0.62.2"` under `Win32_Media_MediaFoundation`; zero `Cargo.toml`/`Cargo.lock` edits).
  2. In `ActiveMft::activate_and_configure`:
     - Before `SetOutputType`/`SetInputType`, inside `if let Some(api) = &codec_api`: when `config.codec == VideoCodec::H264`, set `CODECAPI_AVEncMPVDefaultBPictureCount` to `VARIANT::from(H264_ZERO_B_PICTURE_COUNT)` (best-effort `let _ = api.SetValue(...)`, matching existing `ICodecAPI` properties). Never set for `VideoCodec::AV1`.
     - On `out_type`: when `mf_h264_zero_reorder_profile(config.codec).is_some()`, set `out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;` before `transform.SetOutputType(output_stream_id, &out_type, 0)?` so any H.264 MFT rejecting Baseline fails `activate_and_configure` and `ActiveMft::open` falls through to the next HW or SW candidate. Never set for `VideoCodec::AV1`.
     - Store `codec: config.codec` and `h264_param_sets: H264AnnexBParamSetCache::new()` on `ActiveMft` (every MFT open, resolution-change reopen, `ReopenOnce`, and HW→SW fallback constructs a fresh `ActiveMft` with an empty cache).
  3. In `ActiveMft::pull_output_once`:
     - On `Ok(())`, after `extract_sample_payload(&sample)?`: if `self.codec == VideoCodec::H264`, normalize `payload = self.h264_param_sets.process_access_unit(payload, is_keyframe);`. Never invoke on `VideoCodec::AV1`.
     - On `MF_E_TRANSFORM_STREAM_CHANGE`: call `self.h264_param_sets.clear();` before renegotiating `SetOutputType`.

### §2.2 `perigee-client` GStreamer `decode_optional`, Latest-Sample Draining & Bounded Stall Recovery (`crates/perigee-client/src/decode.rs`)

- Unconditionally compiled (cross-platform) methods on `GstDecodeBufferingState`:
  ```rust
  impl GstDecodeBufferingState {
      pub fn new() -> Self
      pub fn consecutive_buffered_frames(&self) -> u32
      pub fn saw_keyframe_since_open(&self) -> bool
      pub fn on_pipeline_reset(&mut self)
      pub fn on_frame_decoded(&mut self)
      pub fn on_input_frame(&mut self, is_keyframe: bool)
      pub fn on_non_error_timeout(
          &mut self,
          is_hardware_decoder: bool,
          has_decoded_frame: bool,
          is_keyframe: bool,
      ) -> GstDecodeBufferingAction
  }
  ```
  - `on_pipeline_reset`: sets `consecutive_buffered_frames = 0` and `saw_keyframe_since_open = false`.
  - `on_frame_decoded`: sets `consecutive_buffered_frames = 0` (does not clear `saw_keyframe_since_open`).
  - `on_input_frame(is_keyframe)`: if `is_keyframe`, sets `saw_keyframe_since_open = true`.
  - `on_non_error_timeout(is_hardware_decoder, has_decoded_frame, is_keyframe)`:
    1. If `is_keyframe`, sets `saw_keyframe_since_open = true`.
    2. Increments `consecutive_buffered_frames` (saturating).
    3. If `consecutive_buffered_frames <= MAX_GST_CONSECUTIVE_BUFFERED_FRAMES`: returns `GstDecodeBufferingAction::BufferKeepPipeline`.
    4. Otherwise: computes `should_fallback = is_hardware_decoder && !has_decoded_frame && self.saw_keyframe_since_open`, calls `self.on_pipeline_reset()`, and returns `TearDownAndFallbackToSoftware` if `should_fallback` else `TearDownAndReportStall`.
- **Linux `GstreamerVideoDecoder` (`#[cfg(target_os = "linux")]`):**
  - Timeout constants:
    - `PULL_SAMPLE_TIMEOUT = 2s` (retained for strict `VideoDecoder::decode`).
    - `OPTIONAL_INITIAL_KEYFRAME_TIMEOUT = 500ms` (used in `decode_optional` when `!self.has_decoded_frame && frame.is_keyframe && self.buffering.consecutive_buffered_frames() == 0` so cold-start decode on slow CI runners or VA-API surface init completes on frame 1 without flaking).
    - `OPTIONAL_PULL_SAMPLE_TIMEOUT = 150ms` (used in `decode_optional` for all steady-state and subsequent buffered frames).
  - Latest-sample draining: when `appsink.try_pull_sample(timeout)` yields `Some(mut sample)`, drain up to `APPSINK_MAX_BUFFERS` additional already-queued samples non-blockingly via `appsink.try_pull_sample(gst::ClockTime::ZERO)` and decode the newest `sample` into `DecodedFrameSurface` (preserving `frame.frame_id`, `frame.monitor_id`, and `frame.timestamp_us`).
  - `tear_down_pipeline(&mut self)` calls `self.buffering.on_pipeline_reset()` in addition to shutting down `self.active`.
  - `VideoDecoder::decode(&mut self, frame) -> Result<DecodedFrameSurface>`: retains existing strict synchronous behavior (`PULL_SAMPLE_TIMEOUT`, teardown on timeout, returns `Err` when no sample is produced; calls `self.buffering.on_frame_decoded()` on success).
  - `VideoDecoder::decode_optional(&mut self, frame) -> Result<Option<DecodedFrameSurface>>`:
    1. Rejects mismatched `frame.codec != self.codec` and empty `frame.payload.is_empty()` with `Err` (same validation as `decode`).
    2. Captures `had_keyframe_before = frame.is_keyframe || self.buffering.saw_keyframe_since_open()` and records `self.buffering.on_input_frame(frame.is_keyframe)`.
    3. Pushes buffer to `appsrc` and pulls with the optional timeout **without** tearing down the pipeline on a non-error `None` pull:
       - `Ok(surface)`: sets `self.has_decoded_frame = true`, calls `self.buffering.on_frame_decoded()`, returns `Ok(Some(surface))`.
       - `Err(DecodeError::TimeoutOrInput(err))`: calls `self.buffering.on_non_error_timeout(is_hardware_decoder_element(self.element_name), self.has_decoded_frame, frame.is_keyframe)`:
         - `BufferKeepPipeline`: keeps `self.active` alive (`h264parse` SPS/PPS & DPB preserved) and returns `Ok(None)`.
         - `TearDownAndReportStall`: calls `self.tear_down_pipeline()` and returns `Err(err)` (preserving `self.element_name`).
         - `TearDownAndFallbackToSoftware`: if `frame.is_keyframe`, attempts immediate recovery on a fresh software `Self::new(self.codec, false)` via strict decode (returning `Ok(Some(surface))` and swapping `*self` on success); otherwise (or if immediate SW retry fails), calls `self.fallback_to_software(&err)?` and returns `Err(err)` so `ClientSessionPipeline` emits `LossReport` and the next IDR decodes on software.
       - `Err(DecodeError::Pipeline(err))` (push failure, bus error, or sample extraction error; pipeline already torn down):
         - If `is_hardware_decoder_element(self.element_name) && !self.has_decoded_frame && had_keyframe_before`: calls `self.fallback_to_software(&err)?`; if `frame.is_keyframe`, immediately retries on the rebuilt software pipeline (returning `Ok(Some(surface))` on success), else returns `Err(err)`.
         - Otherwise returns `Err(err)` preserving `self.element_name`.
  - `GstreamerAv1Decoder::decode_optional(&mut self, frame)` delegates to `self.inner.decode_optional(frame)`.
  - `ClientVideoDecoder::decode_optional(&mut self, frame)` delegates `VideoCodec::AV1` and `VideoCodec::H264` on `#[cfg(target_os = "linux")]` to `self.av1_decoder` / `self.h264_decoder` `.decode_optional(frame)` (mirroring `#[cfg(target_os = "windows")]`), while `VideoCodec::RawBgra` and non-Linux/non-Windows platforms delegate to `self.decode(frame).map(Some)`.

---

## §3 Schemas, CLI Flags & User-Visible Strings

- No wire protocol, TOML/JSON schema, or CLI flag changes.
- Non-error stall error message on Linux `GstreamerVideoDecoder::decode_optional` timeout/stall remains descriptive (mentions GStreamer `appsink` timeout / stall after exceeding `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` buffered frames) and propagates into `ClientSessionPipeline::demux_loop` to trigger `ControlMessage::LossReport`.
- Non-Linux/non-Windows `ClientVideoDecoder::decode` / `decode_optional` error strings for `AV1`/`H264` remain unchanged (`Linux (GStreamer)` and `Windows (Media Foundation)`).

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero Dependency & `.rocket/` Drift:** `Cargo.toml`, `Cargo.lock`, and `.rocket/` remain untouched across Phase 21. All Windows Media Foundation symbols (`CODECAPI_AVEncMPVDefaultBPictureCount`, `MF_MT_MPEG2_PROFILE`, `eAVEncH264VProfile_Base`) are already available in locked `windows = "0.62.2"` under `Win32_Media_MediaFoundation`. Zero COSMIC libraries.
2. **Codec Isolation:** H.264 Baseline profile, zero B-pictures, and Annex-B SPS/PPS caching apply strictly to `VideoCodec::H264` and never mutate `VideoCodec::AV1` bitstreams or MFT settings.
3. **Decoder Contract Parity:**
   - `VideoDecoder::decode` retains strict single-frame synchronous semantics (`PULL_SAMPLE_TIMEOUT = 2s`, `Err` on missing sample) for all existing callers and unit tests.
   - `VideoDecoder::decode_optional` is the streaming path used by `ClientSessionPipeline::demux_loop` (`crates/perigee-client/src/session.rs:534-564`); `session.rs` requires zero edits.
   - Post-decode VA-API preservation (`BUG-0030` invariant: never fall back from `vah264dec`/`vaav1dec` to software after `has_decoded_frame == true` or on pre-keyframe orphan frames) is preserved on both `decode` and `decode_optional`.
4. **Nebulous Lifecycle Stage:** Stays in `production`. `production -> post_production` and `TASK-0233` (`v0.1.0-rc1`) remain held until Phases 21–23 complete.
5. **Component Boundaries (`.rocket/`):**
   - `STEP 21A` touches only `perigee_host` (`crates/perigee-host/src/encoder_mf.rs`).
   - `STEP 21B` touches `perigee_client` (`crates/perigee-client/src/decode.rs`) and `perigee_cli` integration tests (`crates/perigee-cli/tests/loopback.rs`).

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `FEAT-0010` | `§1.1`, `§1.2`, `§2.1`, `§2.2` | `STEP 21A`, `STEP 21B`, `[USER] 21C` |
| `FEAT-0008` | `§1.2`, `§2.2` | `STEP 21B`, `[USER] 21C` |
| `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0129`, `BUG-0130`, `BUG-0134`, `BUG-0135`, `BUG-0137`, `BUG-0076`, `BUG-0121`, `FEAT-0005`, `FEAT-0006` | Live cross-platform verification & closure carryover from `[USER] 20BE` | `[USER] 21C` (`USER_STEPS.md`) |
