# Phase 17 Authoritative Interface Reference

**Phase goal:** Deliver a working interactive Windows host and Windows client (`FEAT-0010`) with real DXGI Desktop Duplication capture, full Win32 `SendInput` multi-monitor & Set-1 keyboard injection, cross-platform codec capability negotiation (`AV1` primary, `H264` baseline), native Windows Media Foundation HW/SW MFT video encode/decode (zero GStreamer on Windows), Linux GStreamer H.264 interop fallback, `#[cfg(target_os = "windows")]` `build_live_media` + `outputs`/`snapshot` wiring, and Linux↔Windows / H.264 loopback verification.
**Scope:** `Cargo.toml`, `Cargo.lock`, `perigee_protocol` (`crates/perigee-protocol`), `perigee_host` (`crates/perigee-host`), `perigee_client` (`crates/perigee-client`), `perigee_cli` (`crates/perigee-cli`), `.rocket/components/{perigee_host,perigee_client}.toml`.

---

## §1 Shared Types, Enums & Data Structures

### §1.1 Workspace Manifests (`Cargo.toml`, `crates/perigee-client/Cargo.toml`)
- Root `Cargo.toml` `[workspace.dependencies].windows.features` MUST include (in addition to existing features):
  - `"Win32_Media_MediaFoundation"`
  - `"Win32_System_Com"`
  - `"Win32_System_Com_StructuredStorage"`
  - `"Win32_System_Ole"`
  - `"Win32_System_Variant"`
  - `"Win32_UI_WindowsAndMessaging"`
- `crates/perigee-client/Cargo.toml` MUST declare:
  ```toml
  [target.'cfg(target_os = "windows")'.dependencies]
  windows = { workspace = true }
  ```
- `Cargo.lock` records the `perigee-client -> windows` edge offline without adding or bumping any external crate versions (`windows = "0.62.2"` remains locked).

### §1.2 Protocol Codec Negotiation (`crates/perigee-protocol/src/lib.rs`)
- Reuses existing `VideoCodec::{AV1, H265, H264, RawBgra}`, `PixelFormat::{NV12, YUV420P, YUV444P, Rgba8, Bgra8}`, `HandshakeMessage::{ClientHello, AuthResponse}`, and `VideoFrameMessage` without changing positional `postcard` wire layouts (`protocol_version = 1` remains wire-compatible).

### §1.3 Windows DXGI Capture Types (`crates/perigee-host/src/backends/windows.rs`, re-exported in `backends/mod.rs` and `lib.rs`)
- Constants:
  - `pub const MAX_DXGI_RECOVERY_ATTEMPTS: u32 = 3;`
  - `pub const DXGI_ACQUIRE_TIMEOUT_MS: u32 = 16;`
  - `pub const DXGI_ERROR_WAIT_TIMEOUT_RAW: i32 = 0x887A_0027_u32 as i32;`
  - `pub const DXGI_ERROR_ACCESS_LOST_RAW: i32 = 0x887A_0026_u32 as i32;`
  - `pub const DXGI_ERROR_DEVICE_REMOVED_RAW: i32 = 0x887A_0005_u32 as i32;`
  - `pub const DXGI_ERROR_DEVICE_RESET_RAW: i32 = 0x887A_0007_u32 as i32;`
- Enum:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum DxgiAcquireOutcome {
      FrameReady,
      Timeout,
      AccessLost,
      Fatal(i32),
  }
  ```
- Struct for pure-Rust monitor-list construction (cross-platform testable):
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct DxgiOutputDesc {
      pub adapter_index: u32,
      pub output_index: u32,
      pub name: String,
      pub left: i32,
      pub top: i32,
      pub right: i32,
      pub bottom: i32,
      pub refresh_rate_hz: u32,
      pub attached_to_desktop: bool,
  }
  ```
- `WindowsDxgiCapturer`:
  - Preserves existing `pub fn new(display_id: u32, fallback_width: u32, fallback_height: u32) -> Result<Self>` for headless/cross-platform unit-test compatibility (never panics on non-Windows or headless runners).
  - Adds fail-closed live constructor `pub fn connect_live(output_index: usize) -> Result<Self>` (Windows: opens real `ID3D11Device` + `ID3D11DeviceContext` + `IDXGIOutputDuplication` + staging `ID3D11Texture2D` across all adapters/outputs; non-Windows or missing DXGI duplication: returns `Err`).

### §1.4 Windows `SendInput` & Multi-Monitor Pointer Types (`crates/perigee-host/src/backends/windows.rs`, re-exported in `backends/mod.rs` and `lib.rs`)
- Structs:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct Win32VirtualDesktopBounds {
      pub origin_x: i32,
      pub origin_y: i32,
      pub width: u32,
      pub height: u32,
  }

  #[derive(Debug, Clone, Default, PartialEq)]
  pub struct Win32OutputLayout {
      pub monitors: Vec<MonitorInfo>,
      pub active_monitor_id: u32,
      pub virtual_desktop: Option<Win32VirtualDesktopBounds>,
  }

  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct Win32KeyMapping {
      pub virtual_key: u16,
      pub scan_code: u16,
      pub is_extended: bool,
  }
  ```
- Preserves `TranslatedWin32Input`, all `WIN32_*` / `VK_*` constants, and `WindowsSendInputInjector::{new, new_live, injected_count}`.

### §1.5 Host Video Codec & Encoder Types (`crates/perigee-host/src/{lib.rs,encoder.rs,encoder_gst.rs,encoder_mf.rs}`)
- `HostCodec` (`crates/perigee-host/src/lib.rs`, extended in STEP 17F):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
  pub enum HostCodec {
      Raw,
      #[default]
      Av1,
      H264,
  }
  ```
- `crates/perigee-host/src/encoder_gst.rs` (`#[cfg(target_os = "linux")]`):
  - `pub struct GstreamerVideoEncoder` implementing `VideoEncoder`, supporting `VideoCodec::AV1` (`vaav1enc` -> `av1enc`) and `VideoCodec::H264` (`vah264enc` -> `openh264enc` -> `x264enc`, with `h264parse` producing Annex-B `stream-format=byte-stream,alignment=au`).
  - `pub struct GstreamerAv1Encoder` preserved as a public wrapper/type-level facade keeping all existing public methods (`new`, `is_vaapi_available`, `active_element_name`, `config`, `VideoEncoder` impl) backwards compatible.
- `crates/perigee-host/src/encoder_mf.rs` (compiled on all OSes; Win32 COM/MFT FFI gated `#[cfg(target_os = "windows")]`):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum MfBackendKind {
      Hardware,
      Software,
  }

  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct MfEncoderCandidate {
      pub name: String,
      pub codec: VideoCodec,
      pub backend: MfBackendKind,
  }

  pub struct MediaFoundationVideoEncoder { /* opaque; Send + Sync */ }
  ```

### §1.6 Client Video Decoder Types (`crates/perigee-client/src/{lib.rs,decode.rs,decode_mf.rs}`)
- `crates/perigee-client/src/decode.rs`:
  - `#[cfg(target_os = "linux")] pub struct GstreamerVideoDecoder` implementing `VideoDecoder` for `VideoCodec::AV1` (`vaav1dec` -> `av1dec`) and `VideoCodec::H264` (`vah264dec` -> `openh264dec` -> `avdec_h264`), outputting `PixelFormat::Rgba8` (`RGBA`, matching existing `GstreamerAv1Decoder` and `loopback.rs`).
  - `#[cfg(target_os = "linux")] pub struct GstreamerAv1Decoder` preserved with all existing public methods (`new`, `active_element_name`, `VideoDecoder` impl).
  - `pub struct ClientVideoDecoder` lazily dispatches `VideoCodec::RawBgra` (all OSes), `VideoCodec::AV1` & `VideoCodec::H264` (Linux via `GstreamerVideoDecoder`; Windows via `MediaFoundationVideoDecoder`).
- `crates/perigee-client/src/decode_mf.rs` (compiled on all OSes; Win32 COM/MFT FFI gated `#[cfg(target_os = "windows")]`):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum MfDecoderBackendKind {
      Hardware,
      Software,
  }

  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct MfDecoderCandidate {
      pub name: String,
      pub codec: VideoCodec,
      pub backend: MfDecoderBackendKind,
  }

  pub struct MediaFoundationVideoDecoder { /* opaque; Send + Sync */ }
  ```

---

## §2 Public Signatures & Error Contracts

### §2.1 Protocol Codec Negotiation (`crates/perigee-protocol/src/lib.rs`)
```rust
pub fn negotiate_video_codec(
    host_supported: &[VideoCodec],
    client_supported: &[VideoCodec],
) -> Option<VideoCodec>
```
- **Contract:** Iterates `host_supported` in priority order and returns the first `VideoCodec` present in `client_supported`. Returns `None` if either slice is empty or disjoint.
- Callers place `VideoCodec::AV1` ahead of `VideoCodec::H264` in `host_supported` so `AV1` is primary and `H264` is baseline fallback.

### §2.2 Windows DXGI Capture (`crates/perigee-host/src/backends/windows.rs`, re-exported in `backends/mod.rs` and `lib.rs`)
- `crates/perigee-host/src/backends/windows.rs`:
  ```rust
  pub fn classify_dxgi_acquire_hresult(hresult: i32) -> DxgiAcquireOutcome
  pub fn copy_dxgi_staging_rows(
      src: &[u8],
      row_pitch: usize,
      width: u32,
      height: u32,
      bytes_per_pixel: usize,
  ) -> Result<Vec<u8>>
  pub fn build_dxgi_monitor_list(outputs: &[DxgiOutputDesc]) -> Vec<MonitorInfo>
  pub fn format_windows_monitor_list(monitors: &[MonitorInfo]) -> String
  pub fn enumerate_windows_outputs() -> Result<Vec<MonitorInfo>>
  impl WindowsDxgiCapturer {
      pub fn connect_live(output_index: usize) -> Result<Self>
      pub fn width(&self) -> u32
      pub fn height(&self) -> u32
  }
  ```
- **Formatting Contract:** `format_windows_monitor_list(&[])` returns `"no Windows DXGI outputs found"`; non-empty lists format one line per monitor (`"<index>: <name> <width>x<height>+<x>+<y> @<hz>Hz[ (primary)]"` matching Linux `wayland_shm::format_monitor_list` style). Linux `wayland_shm::format_monitor_list` remains untouched.
- **Error & Recovery Contracts:**
  - `copy_dxgi_staging_rows`: rejects `width == 0`, `height == 0`, `bytes_per_pixel == 0`, `row_pitch < width * bytes_per_pixel`, or `src.len() < row_pitch * (height - 1) + width * bytes_per_pixel`; returns tightly packed `width * height * bytes_per_pixel` bytes (stride = `width * bytes_per_pixel`).
  - `build_dxgi_monitor_list`: ignores entries where `!attached_to_desktop` or `right <= left || bottom <= top`; assigns 1-based sequential `monitor_id` (`1..=N`), marks `is_primary = (left == 0 && top == 0)` (falling back to index 0 if none sits at `(0, 0)`), and clamps `refresh_rate_hz` to `1..=500`.
  - `WindowsDxgiCapturer::connect_live(output_index)`: on Windows, enumerates all desktop-attached outputs across all DXGI adapters, selects `output_index` (failing with an out-of-range error if absent), creates `ID3D11Device` (`D3D11_CREATE_DEVICE_BGRA_SUPPORT`), calls `IDXGIOutput1::DuplicateOutput`, stores the live session, and returns `Ok(Self)` with `is_live_display() == true`. On non-Windows, returns `Err` (`"Windows DXGI live capture is only available on Windows"`).
  - Live `capture_next_frame`:
    - `FrameReady`: copies acquired `ID3D11Texture2D` to a CPU-readable `D3D11_USAGE_STAGING` texture (recreated on resolution change), maps with `D3D11_MAP_READ`, copies tightly packed rows via `copy_dxgi_staging_rows`, unmaps, releases DXGI frame via RAII guard, caches the tightly packed frame, and returns `CapturedFrame { stride: width * 4, pixel_format: PixelFormat::Bgra8, is_dmabuf_or_metal_handle: false, .. }`.
    - `Timeout` (`DXGI_ERROR_WAIT_TIMEOUT`): returns the cached last frame if available (reusing pixels for static desktops without blocking indefinitely); if no frame has been captured yet, retries up to bounded attempts before returning a clear timeout error.
    - `AccessLost` (`DXGI_ERROR_ACCESS_LOST` / `DEVICE_REMOVED` / `DEVICE_RESET`): tears down the stale duplication/staging state and re-initializes duplication up to `MAX_DXGI_RECOVERY_ATTEMPTS`; returns contextual `Err` if recovery fails (never falls back to synthetic `0x7F` data in live mode).

### §2.3 Windows `SendInput` & Multi-Monitor Pointer (`crates/perigee-host/src/backends/windows.rs`)
```rust
pub fn map_evdev_to_win32_key(key_code: u32, scancode: u32) -> Option<Win32KeyMapping>
pub fn map_scancode_to_win32_vk(key_code: u32, scancode: u32) -> (u16, u16, bool)
pub fn encode_win32_modifier_transitions(modifiers: KeyModifiers, key_up: bool) -> Vec<TranslatedWin32Input>
pub fn compute_win32_virtual_desktop_bounds(monitors: &[MonitorInfo]) -> Option<Win32VirtualDesktopBounds>
pub fn map_win32_output_pointer_to_virtual_desktop(
    x: f64,
    y: f64,
    monitor_id: u32,
    layout: &Win32OutputLayout,
    frame_width: u32,
    frame_height: u32,
) -> (i32, i32)
pub fn translate_input_event_to_win32_in_layout(
    event: &InputEvent,
    layout: &Win32OutputLayout,
    screen_width: u32,
    screen_height: u32,
) -> Result<Vec<TranslatedWin32Input>>
pub fn translate_input_event_to_win32(
    event: &InputEvent,
    screen_width: u32,
    screen_height: u32,
) -> Result<Vec<TranslatedWin32Input>>

impl WindowsSendInputInjector {
    pub fn set_screen_size(&self, width: u32, height: u32)
    pub fn set_output_layout(&self, monitors: Vec<MonitorInfo>, active_monitor_id: u32)
    pub fn virtual_desktop_bounds(&self) -> Win32VirtualDesktopBounds
}
```
- **Keyboard Translation Contracts:**
  - `map_evdev_to_win32_key` translates Linux `evdev` scancodes (emitted by `perigee-client/src/window.rs`) to real Win32 `(virtual_key, set1_scancode, is_extended)` across the full US-104/ISO keyboard:
    - Non-extended keys (`evdev 1..=88`, e.g., `Escape=1 -> (0x1B, 0x01, false)`, `KeyA=30 -> (0x41, 0x1E, false)`, `F1=59 -> (0x70, 0x3B, false)`, `F12=88 -> (0x7B, 0x58, false)`, `ShiftLeft=42 -> (0xA0, 0x2A, false)`, `ShiftRight=54 -> (0xA1, 0x36, false)`, `ControlLeft=29 -> (0xA2, 0x1D, false)`, `AltLeft=56 -> (0xA4, 0x38, false)`, numpad `Kp0..Kp9`, punctuation, `CapsLock`/`NumLock`/`ScrollLock`).
    - Extended `E0`-prefixed keys (`is_extended = true`): `KpEnter=96 -> (0x0D, 0x1C)`, `ControlRight=97 -> (0xA3, 0x1D)`, `KpDivide=98 -> (0x6F, 0x35)`, `PrintScreen=99 -> (0x2C, 0x37)`, `AltRight=100 -> (0xA5, 0x38)`, `Home=102 -> (0x24, 0x47)`, `ArrowUp=103 -> (0x26, 0x48)`, `PageUp=104 -> (0x21, 0x49)`, `ArrowLeft=105 -> (0x25, 0x4B)`, `ArrowRight=106 -> (0x27, 0x4D)`, `End=107 -> (0x23, 0x4F)`, `ArrowDown=108 -> (0x28, 0x50)`, `PageDown=109 -> (0x22, 0x51)`, `Insert=110 -> (0x2D, 0x52)`, `Delete=111 -> (0x2E, 0x53)`, `SuperLeft=125 -> (0x5B, 0x5B)`, `SuperRight=126 -> (0x5C, 0x5C)`, `Menu=127 -> (0x5D, 0x5D)`.
    - When `scancode == 0` (or unmapped), falls back strictly to validated ASCII/X11 keysym → Win32 VK translation (never raw `(key_code & 0xFFFF)` that turns lowercase `'q'` (`0x71`) into `VK_F2` or leaks X11 keysyms `0xFF0D`); returns `None` for unmappable keys.
  - `map_scancode_to_win32_vk` delegates to `map_evdev_to_win32_key`, returning `(0, 0, false)` when unmapped.
  - `encode_win32_modifier_transitions` emits real Win32 Set-1 scancodes (`0x2A`, `0x1D`, `0x38`, `0x5B`) with `WIN32_KEYEVENTF_SCANCODE` (plus `WIN32_KEYEVENTF_EXTENDEDKEY` for `LWin`, and `WIN32_KEYEVENTF_KEYUP` when `key_up == true`).
  - `translate_input_event_to_win32_in_layout` / `translate_input_event_to_win32` emit ONLY the target key's own `KEYBDINPUT` for `InputEvent::KeyEvent` (no synthetic modifier press/release wrapper, preventing premature Shift/Ctrl release when the client sends physical modifier `KeyEvent`s); if `map_evdev_to_win32_key` returns `None`, returns `Ok(Vec::new())` rather than injecting a corrupt scancode.
- **Pointer Translation Contracts:**
  - Absolute `MouseMove`, `MouseButton`, and `TouchEvent`:
    - If `(0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)`: treats `(x, y)` as normalized ratio on the target monitor (e.g., `perigee-host input-test` and normalized callers, matching `uinput.rs`), converting to monitor-local pixels `ratio * (monitor_dim - 1)` then adding `(monitor.x, monitor.y)` before normalizing against `virtual_desktop` `(origin_x, origin_y, width, height)` into `0..=65535` with `WIN32_MOUSEEVENTF_ABSOLUTE | WIN32_MOUSEEVENTF_VIRTUALDESK`.
    - Otherwise (pixel-space coordinates `0..=frame_w-1` / `0..=frame_h-1`, e.g., `perigee-client/src/window.rs` `map_surface_point_to_frame` or negative virtual-desktop coords): converts against `frame_width`/`frame_height` into target monitor coordinates (or direct virtual-desktop coordinates when no multi-monitor layout is set) and normalizes to `0..=65535`.
    - On Windows, `WindowsSendInputInjector::virtual_desktop_bounds()` prefers the active `Win32OutputLayout::virtual_desktop` (computed from `set_output_layout` or queried via `GetSystemMetrics(SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN)` when no layout is set).
  - Relative `MouseMove` (`is_absolute == false`): emits `WIN32_MOUSEEVENTF_MOVE` with `x.round() as i32`, `y.round() as i32` (finite-guarded to `0`) without `ABSOLUTE` or `VIRTUALDESK`.

### §2.4 Host Video Encoders (`crates/perigee-host/src/{encoder.rs,encoder_gst.rs,encoder_mf.rs}`)
- `crates/perigee-host/src/encoder.rs` (cross-platform):
  ```rust
  pub fn bgra_or_rgba_to_nv12(frame: &CapturedFrame) -> Result<Vec<u8>>
  ```
  - Converts `PixelFormat::Bgra8` or `PixelFormat::Rgba8` (respecting `frame.stride >= width * 4`) to tightly packed `NV12` (`width * height` Y plane + `width * height / 2` interleaved UV plane; rejects odd/zero dimensions or `width < 2 || height < 2` or unsupported formats cleanly; if input is already `PixelFormat::NV12` with valid size, copies/packs cleanly). Uses BT.601 studio-range integer arithmetic (`Y` in `16..=235`, `U`/`V` in `16..=240`).
- `crates/perigee-host/src/encoder_gst.rs` (`#[cfg(target_os = "linux")]`):
  ```rust
  impl GstreamerVideoEncoder {
      pub fn new(config: EncoderConfig) -> Result<Self>
      pub fn active_element_name(&self) -> &'static str
      pub fn codec(&self) -> VideoCodec
      pub fn config(&self) -> &EncoderConfig
  }
  ```
  - Supports `VideoCodec::AV1` (candidate order: `vaav1enc` when `enable_hardware_accel`, then `av1enc`) and `VideoCodec::H264` (candidate order: `vah264enc` when `enable_hardware_accel`, then `openh264enc`, then `x264enc`; always followed by `h264parse config-interval=-1` + caps `video/x-h264,stream-format=byte-stream,alignment=au`).
  - Runtime hardware-to-software fallback mirrors existing AV1 policy (first-frame hardware pipeline error falls back cleanly to software candidate).
  - Enforces keyframe invariant (`frame_counter == 1 || force_keyframe || frame_counter.is_multiple_of(keyframe_interval as u64)`), monotonic PTS across `update_framerate`, and `VideoFrameMessage.codec == self.codec()`.
- `crates/perigee-host/src/encoder_mf.rs` (cross-platform module):
  ```rust
  pub fn select_mf_encoder_candidate(
      candidates: &[MfEncoderCandidate],
      codec: VideoCodec,
      prefer_hardware: bool,
  ) -> Option<&MfEncoderCandidate>
  pub fn available_mf_encoder_codecs() -> Vec<VideoCodec>
  impl MediaFoundationVideoEncoder {
      pub fn new(config: EncoderConfig) -> Result<Self>
      pub fn backend_kind(&self) -> MfBackendKind
      pub fn codec(&self) -> VideoCodec
      pub fn config(&self) -> &EncoderConfig
  }
  ```
  - `select_mf_encoder_candidate`: pure-Rust selector prioritizing `Hardware` over `Software` when `prefer_hardware == true` (and `Software` first when `false`), filtered by `codec`.
  - `available_mf_encoder_codecs()`: on Windows, initializes COM MTA + `MFStartup` (with RAII cleanup) and enumerates `MFT_CATEGORY_VIDEO_ENCODER` via `MFTEnumEx` for `MFVideoFormat_AV1` and `MFVideoFormat_H264`, returning available codecs in `[AV1, H264]` order; on non-Windows, returns `Vec::new()`.
  - `MediaFoundationVideoEncoder`:
    - Accepts `VideoCodec::AV1` or `VideoCodec::H264` (rejects others).
    - On Windows, owns a dedicated MTA worker thread (`CoInitializeEx(COINIT_MULTITHREADED)` + `MFStartup` + `IMFTransform` lifecycle, guaranteeing `Send + Sync` under `tokio::task::spawn_blocking` and clean `MFShutdown` + `CoUninitialize` on `Drop`).
    - Configures output type (`MFVideoFormat_AV1` or `MFVideoFormat_H264`, bitrate, frame size, frame rate, interlace progressive) and input type (`MFVideoFormat_NV12`), supports `ICodecAPI` (`CODECAPI_AVEncVideoForceKeyFrame`, `CODECAPI_AVEncCommonMeanBitRate`, low-latency mode when supported), converts incoming `Bgra8`/`Rgba8` via `bgra_or_rgba_to_nv12`, enforces the keyframe invariant, and falls back from HW MFT to SW MFT if HW initialization/first-frame encode fails.
    - On non-Windows, `MediaFoundationVideoEncoder::new` returns `Err("Windows Media Foundation video encoder is only available on Windows")`.

### §2.5 Client Video Decoders & Handshake (`crates/perigee-client/src/{decode.rs,decode_mf.rs,session.rs}`)
- `crates/perigee-client/src/decode_mf.rs` (cross-platform module):
  ```rust
  pub fn nv12_to_bgra8(nv12: &[u8], width: u32, height: u32, stride: u32) -> Result<Vec<u8>>
  pub fn select_mf_decoder_candidate(
      candidates: &[MfDecoderCandidate],
      codec: VideoCodec,
      prefer_hardware: bool,
  ) -> Option<&MfDecoderCandidate>
  pub fn available_mf_decoder_codecs() -> Vec<VideoCodec>
  impl MediaFoundationVideoDecoder {
      pub fn new(codec: VideoCodec, prefer_hardware: bool) -> Result<Self>
      pub fn codec(&self) -> VideoCodec
      pub fn backend_kind(&self) -> MfDecoderBackendKind
  }
  ```
  - `nv12_to_bgra8`: pure-Rust BT.601 studio-range `NV12` → tightly packed `PixelFormat::Bgra8` (`width * height * 4` bytes, alpha `0xFF`, respects `stride >= width`, validates plane lengths and even/non-zero dimensions).
  - `MediaFoundationVideoDecoder`: implements `VideoDecoder`; on Windows, owns a dedicated COM MTA worker thread + `IMFTransform` (`MFT_CATEGORY_VIDEO_DECODER`, HW priority with SW fallback), handles `MF_E_TRANSFORM_STREAM_CHANGE` output-type renegotiation, converts decoded `NV12` to `Bgra8` via `nv12_to_bgra8` (which `wgpu` `GpuState::upload_frame` and `encode_ppm` accept alongside Linux `GstreamerVideoDecoder`'s `Rgba8`); on non-Windows, `new` returns `Err`.
- `crates/perigee-client/src/decode.rs`:
  ```rust
  #[cfg(target_os = "linux")]
  impl GstreamerVideoDecoder {
      pub fn new(codec: VideoCodec, prefer_hardware: bool) -> Result<Self>
      pub fn codec(&self) -> VideoCodec
      pub fn active_element_name(&self) -> &'static str
  }

  impl ClientVideoDecoder {
      pub fn supported_codecs() -> Vec<VideoCodec>
  }
  ```
  - `ClientVideoDecoder::supported_codecs()`:
    - Linux: `[VideoCodec::AV1, VideoCodec::H264, VideoCodec::RawBgra]`.
    - Windows: `[available_mf_decoder_codecs() in AV1->H264 order..., VideoCodec::RawBgra]` (ensuring `[VideoCodec::H264, VideoCodec::RawBgra]` minimum if built-in H.264 MFT is present, or `[VideoCodec::AV1, VideoCodec::H264, VideoCodec::RawBgra]` when AV1 MFT is also present).
    - Other OSes (macOS pending Phase 20+): `[VideoCodec::RawBgra]`; decoding `VideoCodec::AV1` or `VideoCodec::H264` on non-Linux/non-Windows returns an error containing `"Linux (GStreamer)"` and `"Windows (Media Foundation)"`.
- `crates/perigee-client/src/session.rs`:
  - `SessionConfig::resolved_supported_codecs(&self) -> Vec<VideoCodec>`: starts from `ClientVideoDecoder::supported_codecs()`, promotes `self.preferred_video_codec` to index 0 if present in supported codecs (deduplicated), and never advertises unsupported `VideoCodec::H265`. Used when constructing `HandshakeMessage::ClientHello`.

### §2.6 Host Live Media Wiring, Codec Negotiation & CLI/Worker/Broker (`crates/perigee-host/src/{daemon.rs,host.rs,backends/worker.rs,backends/broker.rs}`)
- `crates/perigee-host/src/daemon.rs`:
  ```rust
  pub fn host_offered_video_codecs(media: MediaMode, codec: HostCodec) -> Vec<VideoCodec>
  ```
  - `StandIn + Raw` → `[VideoCodec::RawBgra]`.
  - `HostCodec::Av1` → Linux: `[VideoCodec::AV1, VideoCodec::H264]`; Windows: `available_mf_encoder_codecs()` (ordered `AV1`, `H264`); other OSes: `[]`.
  - `HostCodec::H264` → Linux: `[VideoCodec::H264]`; Windows: `[VideoCodec::H264]` if in `available_mf_encoder_codecs()` else `[]`; other OSes: `[]`.
  - `PerigeeHostDaemon::serve_connection`:
    - When `self.media == MediaMode::StandIn && self.codec == HostCodec::Raw`: keeps existing fixture behavior (accepts any non-empty `ClientHello.supported_codecs` and streams `RawBgra`, preserving all existing StandIn tests).
    - Otherwise (compressed `HostCodec::Av1` or `HostCodec::H264`): computes `negotiate_video_codec(&host_offered_video_codecs(self.media, self.codec), &client_supported_codecs)`. If `None`, replies with `HandshakeMessage::AuthResponse { success: false, session_token: None, error_message: Some(...) }` and returns `Err`; if `Some(VideoCodec::AV1)` provisions session with `HostCodec::Av1`; if `Some(VideoCodec::H264)` provisions session with `HostCodec::H264`.
  - `#[cfg(target_os = "windows")] HostSessionEngine::build_live_media`:
    - Opens `WindowsDxgiCapturer::connect_live(output_index)`.
    - Constructs `Arc<WindowsSendInputInjector>` via `WindowsSendInputInjector::new_live(capturer.width(), capturer.height())`, populates `set_output_layout(monitors, display_id)` from `capturer.enumerate_monitors()`, and installs `screen_sink` calling `injector.set_screen_size(w, h)`.
    - Constructs `MediaFoundationVideoEncoder` via `build_live_encoder(encoder_config, codec)` (`AV1` or `H264`, `LIVE_AV1_FPS`).
  - `HostSessionEngine::build_live_encoder`:
    - Rejects `HostCodec::Raw` with error containing `"RawVideoEncoder is retired from live/follow-seat sessions; use HostCodec::Av1 or HostCodec::H264"`.
    - Linux: constructs `GstreamerVideoEncoder::new(...)` for `HostCodec::Av1` (`VideoCodec::AV1`) or `HostCodec::H264` (`VideoCodec::H264`).
    - Windows: constructs `MediaFoundationVideoEncoder::new(...)` for `HostCodec::Av1` (`VideoCodec::AV1`) or `HostCodec::H264` (`VideoCodec::H264`).
  - `MediaMode::StandIn` with `HostCodec::Av1` or `HostCodec::H264`:
    - Linux: `GstreamerVideoEncoder::new(...)` (`enable_hardware_accel = false`, `VideoCodec::AV1` or `VideoCodec::H264`).
    - Windows: `MediaFoundationVideoEncoder::new(...)` (`VideoCodec::AV1` or `VideoCodec::H264`).
    - Other OSes (macOS pending Phase 20+): returns an error containing `"Linux (GStreamer)"` and `"Windows (Media Foundation)"`.
- `crates/perigee-host/src/host.rs`:
  - `parse_codec`: accepts `"raw"`, `"av1"`, `"h264"`; live/follow-seat default remains `HostCodec::Av1` and still rejects `"raw"`.
  - `parse_capture_worker_args` & `worker_frame_budget_and_interval`: accept `HostCodec::Av1` and `HostCodec::H264` identically (full-resolution 64 MiB worker pipe budget, 30 FPS); still reject `HostCodec::Raw`.
  - `run_host_tool`: on `#[cfg(target_os = "windows")]`, `HostTool::Outputs` calls `enumerate_windows_outputs()` + `format_windows_monitor_list()`, and `HostTool::Snapshot { out, output, .. }` captures one live frame via `WindowsDxgiCapturer::connect_live(*output)` and writes PPM to `out`.
- `crates/perigee-host/src/backends/{worker.rs,broker.rs}`:
  - `WorkerCommand::build_with_options`, `format_spawn_request`, and `parse_spawn_request` support `HostCodec::H264` (`"h264"`) alongside `HostCodec::Av1` (`"av1"`); `parse_spawn_request` still rejects `"raw"`.

---

## §3 Schemas, CLI Flags & User-Visible Strings

- `perigee-host --codec <av1|h264|raw>` / `PERIGEE_CODEC=<av1|h264|raw>`:
  - Default for `--media live` and `--media follow-seat`: `av1` (negotiates down to `h264` if client or host only supports H.264).
  - Reject `--codec raw` with `--media live` or `--media follow-seat` with error containing `"HostCodec::Av1"` (preserving existing `daemon.rs` test assertion while also naming `HostCodec::H264`).
- `capture-worker --codec <av1|h264>` and `CaptureBroker` wire protocol `SPAWN <output> <mode> [av1|h264]`:
  - Omitted 3rd token defaults to `HostCodec::Av1`.
  - `"raw"` remains rejected.
- `AuthResponse` codec-mismatch rejection: `success: false, session_token: None, error_message: Some("No compatible video codec between host ... and client ...")`.
- Wire compressed video framing:
  - `VideoCodec::AV1`: TU-aligned `obu-stream` (`alignment=tu`).
  - `VideoCodec::H264`: Annex-B byte-stream AU-aligned (`00 00 00 01` start codes, `stream-format=byte-stream, alignment=au`, SPS/PPS emitted on every IDR keyframe).

---

## §4 Cross-Step Invariants & Ownership Boundaries

1. **Zero GStreamer on Windows:** `crates/perigee-host/Cargo.toml` and `crates/perigee-client/Cargo.toml` keep `gstreamer*` strictly under `[target.'cfg(target_os = "linux")'.dependencies]`.
2. **Locked offline builds:** Only STEP 17A modifies `Cargo.toml`, `crates/perigee-client/Cargo.toml`, and `Cargo.lock`; Steps 17B–17F run strictly `--locked`.
3. **FFI Safety:** Every `unsafe` FFI call (DXGI, D3D11, `SendInput`, `GetSystemMetrics`, COM, Media Foundation) MUST have a preceding `// SAFETY:` comment explaining pointer validity, lifetime, and COM/thread-safety invariants.
4. **Cross-Platform Testability:** Pure-Rust helpers (`negotiate_video_codec`, `copy_dxgi_staging_rows`, `classify_dxgi_acquire_hresult`, `build_dxgi_monitor_list`, `map_evdev_to_win32_key`, `compute_win32_virtual_desktop_bounds`, `map_win32_output_pointer_to_virtual_desktop`, `bgra_or_rgba_to_nv12`, `nv12_to_bgra8`, `select_mf_encoder_candidate`, `select_mf_decoder_candidate`) compile and pass unit tests unconditionally on Linux, macOS, and Windows.
5. **Preserved StandIn Compatibility:** `MediaMode::StandIn` + `HostCodec::Raw` remains untouched as the offline test fixture for all existing unit and loopback tests.
6. **Rocket Bench Hierarchy:** Only `files` arrays in `.rocket/components/perigee_host.toml` (STEP 17D) and `.rocket/components/perigee_client.toml` (STEP 17E) are updated to include `encoder_mf.rs` and `decode_mf.rs`; `.rocket/project.toml` containment/dependency edges remain intact with zero `rktb --path . audit --strict` errors or `HierarchyDrift` warnings.
7. **WTS Session-0 Scope Boundary:** Unattended Windows Session-0 service capture/input worker broker (`BUG-0076`) remains deferred to Phase 19 per resolved Decision D4; Phase 17 delivers interactive user-session Windows host + client (`FEAT-0010` Deliverables 1–3 + live wiring).

---

## §5 Nebulous Traceability

| Nebulous ID | Covered By Section(s) | Planned Step(s) / `[USER]` |
| :--- | :--- | :--- |
| `FEAT-0010` (DXGI capture, Win32 `SendInput`, MF AV1/H.264 encode/decode, codec negotiation, Windows live wiring, H.264/negotiation loopback) | `§1.1`–`§1.6`, `§2.1`–`§2.6`, `§3`, `§4` | `STEP 17A`, `STEP 17B`, `STEP 17C`, `STEP 17D`, `STEP 17E`, `STEP 17F`, `STEP 17G`, `[USER] 17H` |
| `BUG-0097`, `BUG-0098`, `TASK-0067` (CI green confirmation carried from `[USER] 16G` if not yet signed off) | `§1.1`, `§4` | `[USER] 17H` |
| `BUG-0070`, `BUG-0071`, `TASK-0103`, `FEAT-0005`, `FEAT-0006` (live Wayland + Windows verification carried from `[USER] 16G` if not yet signed off) | `§2.6`, `§4` | `[USER] 17H` |
