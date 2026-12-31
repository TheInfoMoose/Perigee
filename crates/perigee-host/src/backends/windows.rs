//! Windows `DXGI Desktop Duplication` (`IDXGIOutputDuplication` / `ID3D11Texture2D`) frame capture
//! and Win32 `SendInput` (`INPUT_MOUSE` / `INPUT_KEYBOARD`) input injection backend.
//!
//! `WindowsDxgiCapturer::connect_live` opens a real `IDXGIOutput1::DuplicateOutput` +
//! `D3D11_USAGE_STAGING` capture session on Windows with multi-adapter/multi-output enumeration
//! and automatic `DXGI_ERROR_ACCESS_LOST` recovery, while `WindowsDxgiCapturer::new` preserves
//! deterministic headless fallback for cross-platform unit tests.
//!
//! Uses the locked `windows = "0.62.2"` crate (`Win32_Foundation`, `Win32_Graphics_Dxgi`,
//! `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D11`,
//! `Win32_Graphics_Gdi`, `Win32_UI_Input_KeyboardAndMouse`) under `#[cfg(target_os = "windows")]`
//! while providing cross-platform surface layout validation, row-pitch staging copy,
//! `0..=65535` absolute coordinate normalization, and virtual-key/scancode translation on all host
//! targets.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use tracing::{debug, info};

use perigee_protocol::{
    ElementState, InputEvent, KeyModifiers, MonitorInfo, MouseButtonCode, PixelFormat, TouchPhase,
    WheelUnit,
};

use crate::backends::{FrameCapturer, ResizeOutcome, validate_and_normalize_resize_request};
use crate::{CaptureBackendType, CapturedFrame, HostInputInjector};

/// Maximum consecutive DXGI duplication re-initialization attempts after `DXGI_ERROR_ACCESS_LOST`
/// or D3D11 device-lost errors before failing the capture call.
pub const MAX_DXGI_RECOVERY_ATTEMPTS: u32 = 3;
/// Timeout in milliseconds passed to `IDXGIOutputDuplication::AcquireNextFrame`.
pub const DXGI_ACQUIRE_TIMEOUT_MS: u32 = 16;
/// Raw `DXGI_ERROR_WAIT_TIMEOUT` HRESULT (`0x887A0027`).
pub const DXGI_ERROR_WAIT_TIMEOUT_RAW: i32 = 0x887A_0027_u32 as i32;
/// Raw `DXGI_ERROR_ACCESS_LOST` HRESULT (`0x887A0026`).
pub const DXGI_ERROR_ACCESS_LOST_RAW: i32 = 0x887A_0026_u32 as i32;
/// Raw `DXGI_ERROR_DEVICE_REMOVED` HRESULT (`0x887A0005`).
pub const DXGI_ERROR_DEVICE_REMOVED_RAW: i32 = 0x887A_0005_u32 as i32;
/// Raw `DXGI_ERROR_DEVICE_RESET` HRESULT (`0x887A0007`).
pub const DXGI_ERROR_DEVICE_RESET_RAW: i32 = 0x887A_0007_u32 as i32;

/// Raw `DXGI_FORMAT_R8G8B8A8_UNORM` discriminant (`28`).
pub const DXGI_FORMAT_R8G8B8A8_UNORM_RAW: u32 = 28;
/// Raw `DXGI_FORMAT_R8G8B8A8_UNORM_SRGB` discriminant (`29`).
pub const DXGI_FORMAT_R8G8B8A8_UNORM_SRGB_RAW: u32 = 29;
/// Raw `DXGI_FORMAT_B8G8R8A8_UNORM` discriminant (`87`).
pub const DXGI_FORMAT_B8G8R8A8_UNORM_RAW: u32 = 87;
/// Raw `DXGI_FORMAT_B8G8R8A8_UNORM_SRGB` discriminant (`91`).
pub const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_RAW: u32 = 91;
/// Raw `DXGI_FORMAT_NV12` discriminant (`103`).
pub const DXGI_FORMAT_NV12_RAW: u32 = 103;

/// Win32 `MOUSEEVENTF_MOVE` flag (`0x0001`).
pub const WIN32_MOUSEEVENTF_MOVE: u32 = 0x0001;
/// Win32 `MOUSEEVENTF_LEFTDOWN` flag (`0x0002`).
pub const WIN32_MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
/// Win32 `MOUSEEVENTF_LEFTUP` flag (`0x0004`).
pub const WIN32_MOUSEEVENTF_LEFTUP: u32 = 0x0004;
/// Win32 `MOUSEEVENTF_RIGHTDOWN` flag (`0x0008`).
pub const WIN32_MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
/// Win32 `MOUSEEVENTF_RIGHTUP` flag (`0x0010`).
pub const WIN32_MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
/// Win32 `MOUSEEVENTF_MIDDLEDOWN` flag (`0x0020`).
pub const WIN32_MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
/// Win32 `MOUSEEVENTF_MIDDLEUP` flag (`0x0040`).
pub const WIN32_MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
/// Win32 `MOUSEEVENTF_XDOWN` flag (`0x0080`).
pub const WIN32_MOUSEEVENTF_XDOWN: u32 = 0x0080;
/// Win32 `MOUSEEVENTF_XUP` flag (`0x0100`).
pub const WIN32_MOUSEEVENTF_XUP: u32 = 0x0100;
/// Win32 `MOUSEEVENTF_WHEEL` vertical wheel flag (`0x0800`).
pub const WIN32_MOUSEEVENTF_WHEEL: u32 = 0x0800;
/// Win32 `MOUSEEVENTF_HWHEEL` horizontal wheel flag (`0x1000`).
pub const WIN32_MOUSEEVENTF_HWHEEL: u32 = 0x1000;
/// Win32 `MOUSEEVENTF_VIRTUALDESK` multi-monitor coordinate flag (`0x4000`).
pub const WIN32_MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
/// Win32 `MOUSEEVENTF_ABSOLUTE` normalized `0..=65535` coordinate flag (`0x8000`).
pub const WIN32_MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;

/// Win32 `XBUTTON1` (`Back`) mouse data constant (`0x0001`).
pub const WIN32_XBUTTON1: u32 = 0x0001;
/// Win32 `XBUTTON2` (`Forward`) mouse data constant (`0x0002`).
pub const WIN32_XBUTTON2: u32 = 0x0002;
/// Standard Win32 `WHEEL_DELTA` quantum (`120` units per detent).
pub const WIN32_WHEEL_DELTA: i32 = 120;

/// Win32 `KEYEVENTF_EXTENDEDKEY` flag (`0x0001`).
pub const WIN32_KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
/// Win32 `KEYEVENTF_KEYUP` flag (`0x0002`).
pub const WIN32_KEYEVENTF_KEYUP: u32 = 0x0002;
/// Win32 `KEYEVENTF_UNICODE` flag (`0x0004`).
pub const WIN32_KEYEVENTF_UNICODE: u32 = 0x0004;
/// Win32 `KEYEVENTF_SCANCODE` flag (`0x0008`).
pub const WIN32_KEYEVENTF_SCANCODE: u32 = 0x0008;

/// Win32 Virtual-Key code for `VK_SHIFT` (`0x10`).
pub const VK_SHIFT_CODE: u16 = 0x10;
/// Win32 Virtual-Key code for `VK_CONTROL` (`0x11`).
pub const VK_CONTROL_CODE: u16 = 0x11;
/// Win32 Virtual-Key code for `VK_MENU` / Alt (`0x12`).
pub const VK_MENU_CODE: u16 = 0x12;
/// Win32 Virtual-Key code for `VK_LWIN` (`0x5B`).
pub const VK_LWIN_CODE: u16 = 0x5B;

/// Maps a Windows `DXGI_FORMAT` discriminant to the corresponding Perigee wire [`PixelFormat`].
pub fn map_dxgi_format_to_wire(dxgi_format: u32) -> Option<PixelFormat> {
    match dxgi_format {
        DXGI_FORMAT_B8G8R8A8_UNORM_RAW | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_RAW => {
            Some(PixelFormat::Bgra8)
        }
        DXGI_FORMAT_R8G8B8A8_UNORM_RAW | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB_RAW => {
            Some(PixelFormat::Rgba8)
        }
        DXGI_FORMAT_NV12_RAW => Some(PixelFormat::NV12),
        _ => None,
    }
}

/// Metadata describing a single subresource / plane within a `D3D11_MAPPED_SUBRESOURCE` or DXGI surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DxgiSubresourceLayout {
    /// Zero-based subresource or plane index (`0` for `BGRA8`/`RGBA8` or `NV12` luma; `1` for `NV12` chroma).
    pub subresource_index: u32,
    /// Plane width in pixels.
    pub width: u32,
    /// Plane height in pixels.
    pub height: u32,
    /// Row pitch (`RowPitch`) in bytes.
    pub row_pitch: u32,
    /// Total depth/slice pitch (`DepthPitch`) in bytes.
    pub depth_pitch: u32,
    /// Byte offset from the base of the staging / shared texture memory.
    pub offset: u32,
}

/// Staging Windows `IDXGIOutputDuplication` (`ID3D11Texture2D`) surface descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDxgiSurfaceDescriptor {
    /// Zero-based DXGI output index (`IDXGIAdapter1::EnumOutputs`).
    pub output_index: u32,
    /// Total desktop output width in pixels.
    pub width: u32,
    /// Total desktop output height in pixels.
    pub height: u32,
    /// Raw `DXGI_FORMAT` value.
    pub dxgi_format: u32,
    /// Mapped Perigee wire [`PixelFormat`].
    pub pixel_format: PixelFormat,
    /// Indicates whether the texture exports a DXGI shared NT handle (`D3D11_RESOURCE_MISC_SHARED_NTHANDLE`).
    pub is_shared_nt_handle: bool,
    /// Indicates whether `DXGI_OUTDUPL_DESC.DesktopImageInSystemMemory` is active.
    pub desktop_image_in_system_memory: bool,
    /// Per-plane subresource pitch and offset layout.
    pub subresources: Vec<DxgiSubresourceLayout>,
}

impl WindowsDxgiSurfaceDescriptor {
    /// Constructs and validates a new [`WindowsDxgiSurfaceDescriptor`].
    pub fn new(
        output_index: u32,
        width: u32,
        height: u32,
        dxgi_format: u32,
        is_shared_nt_handle: bool,
        desktop_image_in_system_memory: bool,
        subresources: Vec<DxgiSubresourceLayout>,
    ) -> Result<Self> {
        let Some(pixel_format) = map_dxgi_format_to_wire(dxgi_format) else {
            bail!("Unsupported Windows DXGI_FORMAT value: {dxgi_format}");
        };

        let descriptor = Self {
            output_index,
            width,
            height,
            dxgi_format,
            pixel_format,
            is_shared_nt_handle,
            desktop_image_in_system_memory,
            subresources,
        };
        descriptor.validate_layout()?;
        Ok(descriptor)
    }

    /// Creates a standard single-subresource 32-bit `BGRA8` (`DXGI_FORMAT_B8G8R8A8_UNORM`) surface descriptor.
    pub fn new_bgra8(output_index: u32, width: u32, height: u32) -> Result<Self> {
        let row_pitch = width.saturating_mul(4);
        let depth_pitch = row_pitch.saturating_mul(height);
        Self::new(
            output_index,
            width,
            height,
            DXGI_FORMAT_B8G8R8A8_UNORM_RAW,
            true,
            false,
            vec![DxgiSubresourceLayout {
                subresource_index: 0,
                width,
                height,
                row_pitch,
                depth_pitch,
                offset: 0,
            }],
        )
    }

    /// Creates a standard single-subresource 32-bit `RGBA8` (`DXGI_FORMAT_R8G8B8A8_UNORM`) surface descriptor.
    pub fn new_rgba8(output_index: u32, width: u32, height: u32) -> Result<Self> {
        let row_pitch = width.saturating_mul(4);
        let depth_pitch = row_pitch.saturating_mul(height);
        Self::new(
            output_index,
            width,
            height,
            DXGI_FORMAT_R8G8B8A8_UNORM_RAW,
            true,
            false,
            vec![DxgiSubresourceLayout {
                subresource_index: 0,
                width,
                height,
                row_pitch,
                depth_pitch,
                offset: 0,
            }],
        )
    }

    /// Creates a 2-plane `NV12` (`DXGI_FORMAT_NV12`) surface descriptor.
    pub fn new_nv12(output_index: u32, width: u32, height: u32) -> Result<Self> {
        let uv_width = width.div_ceil(2);
        let uv_height = height.div_ceil(2);
        let y_pitch = width;
        let y_depth = y_pitch.saturating_mul(height);
        let uv_pitch = uv_width.saturating_mul(2);
        let uv_depth = uv_pitch.saturating_mul(uv_height);

        Self::new(
            output_index,
            width,
            height,
            DXGI_FORMAT_NV12_RAW,
            true,
            false,
            vec![
                DxgiSubresourceLayout {
                    subresource_index: 0,
                    width,
                    height,
                    row_pitch: y_pitch,
                    depth_pitch: y_depth,
                    offset: 0,
                },
                DxgiSubresourceLayout {
                    subresource_index: 1,
                    width: uv_width,
                    height: uv_height,
                    row_pitch: uv_pitch,
                    depth_pitch: uv_depth,
                    offset: y_depth,
                },
            ],
        )
    }

    /// Validates dimensions, subresource counts, and minimum `row_pitch` / `depth_pitch` invariants.
    pub fn validate_layout(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            bail!(
                "Invalid WindowsDxgiSurfaceDescriptor dimensions: {}x{}",
                self.width,
                self.height
            );
        }
        if self.subresources.is_empty() {
            bail!("WindowsDxgiSurfaceDescriptor must contain at least one D3D11 subresource");
        }

        let min_row_pitch = match self.pixel_format {
            PixelFormat::Bgra8 | PixelFormat::Rgba8 => self.width.saturating_mul(4),
            PixelFormat::NV12 | PixelFormat::YUV420P | PixelFormat::YUV444P => self.width,
        };

        let sub0 = &self.subresources[0];
        if sub0.row_pitch < min_row_pitch {
            bail!(
                "D3D11 subresource 0 row_pitch ({}) is smaller than minimum required pitch ({})",
                sub0.row_pitch,
                min_row_pitch
            );
        }

        let min_depth_pitch = sub0.row_pitch.saturating_mul(self.height);
        if sub0.depth_pitch < min_depth_pitch {
            bail!(
                "D3D11 subresource 0 depth_pitch ({}) is smaller than row_pitch * height ({})",
                sub0.depth_pitch,
                min_depth_pitch
            );
        }

        if self.pixel_format == PixelFormat::NV12 {
            if self.subresources.len() < 2 {
                bail!("NV12 WindowsDxgiSurfaceDescriptor requires 2 subresource planes (Y and UV)");
            }
            let sub1 = &self.subresources[1];
            let min_uv_row_pitch = self.width.div_ceil(2).saturating_mul(2);
            if sub1.row_pitch < min_uv_row_pitch {
                bail!(
                    "D3D11 NV12 UV subresource 1 row_pitch ({}) is smaller than minimum required pitch ({})",
                    sub1.row_pitch,
                    min_uv_row_pitch
                );
            }
            let min_uv_depth_pitch = sub1.row_pitch.saturating_mul(self.height.div_ceil(2));
            if sub1.depth_pitch < min_uv_depth_pitch {
                bail!(
                    "D3D11 NV12 UV subresource 1 depth_pitch ({}) is smaller than row_pitch * uv_height ({})",
                    sub1.depth_pitch,
                    min_uv_depth_pitch
                );
            }
            let min_uv_offset = sub0.offset.saturating_add(sub0.depth_pitch);
            if sub1.offset < min_uv_offset {
                bail!(
                    "D3D11 NV12 UV subresource 1 offset ({}) overlaps Y luma plane end ({})",
                    sub1.offset,
                    min_uv_offset
                );
            }
        }

        Ok(())
    }
}

/// Classification of an `IDXGIOutputDuplication::AcquireNextFrame` HRESULT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DxgiAcquireOutcome {
    /// A new desktop frame was acquired and must be released via `ReleaseFrame`.
    FrameReady,
    /// `DXGI_ERROR_WAIT_TIMEOUT`: no desktop update occurred within the acquire timeout.
    Timeout,
    /// `DXGI_ERROR_ACCESS_LOST`, `DXGI_ERROR_DEVICE_REMOVED`, or `DXGI_ERROR_DEVICE_RESET`.
    AccessLost,
    /// Any other unrecoverable HRESULT returned by `AcquireNextFrame`.
    Fatal(i32),
}

/// Pure-Rust description of an enumerated DXGI adapter output for cross-platform monitor-list construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DxgiOutputDesc {
    /// Zero-based DXGI adapter index (`IDXGIFactory1::EnumAdapters1`).
    pub adapter_index: u32,
    /// Zero-based output index within the adapter (`IDXGIAdapter1::EnumOutputs`).
    pub output_index: u32,
    /// OS device name (e.g. `\\.\DISPLAY1`).
    pub name: String,
    /// Virtual-desktop left edge in pixels.
    pub left: i32,
    /// Virtual-desktop top edge in pixels.
    pub top: i32,
    /// Virtual-desktop right edge in pixels.
    pub right: i32,
    /// Virtual-desktop bottom edge in pixels.
    pub bottom: i32,
    /// Active output refresh rate in Hz.
    pub refresh_rate_hz: u32,
    /// Whether the output is currently attached to the Windows desktop.
    pub attached_to_desktop: bool,
}

/// Classifies a raw Win32 HRESULT from `IDXGIOutputDuplication::AcquireNextFrame`.
pub fn classify_dxgi_acquire_hresult(hresult: i32) -> DxgiAcquireOutcome {
    match hresult {
        0 => DxgiAcquireOutcome::FrameReady,
        DXGI_ERROR_WAIT_TIMEOUT_RAW => DxgiAcquireOutcome::Timeout,
        DXGI_ERROR_ACCESS_LOST_RAW
        | DXGI_ERROR_DEVICE_REMOVED_RAW
        | DXGI_ERROR_DEVICE_RESET_RAW => DxgiAcquireOutcome::AccessLost,
        other => DxgiAcquireOutcome::Fatal(other),
    }
}

/// Copies tightly packed pixel rows from a mapped `D3D11_USAGE_STAGING` texture buffer,
/// stripping per-row `row_pitch` padding and validating buffer bounds.
pub fn copy_dxgi_staging_rows(
    src: &[u8],
    row_pitch: usize,
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || bytes_per_pixel == 0 {
        bail!(
            "Invalid DXGI staging copy dimensions: {}x{} ({} bytes/pixel)",
            width,
            height,
            bytes_per_pixel
        );
    }

    let width_usize = width as usize;
    let height_usize = height as usize;
    let row_bytes = width_usize
        .checked_mul(bytes_per_pixel)
        .ok_or_else(|| anyhow!("DXGI staging row byte width overflow"))?;

    if row_pitch < row_bytes {
        bail!("DXGI staging row_pitch ({row_pitch}) is smaller than row byte width ({row_bytes})");
    }

    let min_src_len = row_pitch
        .checked_mul(height_usize - 1)
        .and_then(|v| v.checked_add(row_bytes))
        .ok_or_else(|| anyhow!("DXGI staging source buffer size overflow"))?;
    if src.len() < min_src_len {
        bail!(
            "DXGI staging source buffer truncated: {} bytes < required {} bytes",
            src.len(),
            min_src_len
        );
    }

    let out_len = row_bytes
        .checked_mul(height_usize)
        .ok_or_else(|| anyhow!("DXGI staging output buffer size overflow"))?;
    let mut dst = Vec::with_capacity(out_len);
    for row in 0..height_usize {
        let start = row * row_pitch;
        dst.extend_from_slice(&src[start..start + row_bytes]);
    }
    Ok(dst)
}

/// Builds a normalized Perigee [`MonitorInfo`] list from enumerated [`DxgiOutputDesc`] entries.
///
/// Filters out outputs not attached to the desktop or with non-positive dimensions, assigns
/// sequential 1-based `monitor_id`s, marks the `(0, 0)` origin monitor primary (falling back to
/// index 0 if none sits at `(0, 0)`), and clamps refresh rates to `1..=500` Hz.
pub fn build_dxgi_monitor_list(outputs: &[DxgiOutputDesc]) -> Vec<MonitorInfo> {
    let mut monitors = Vec::new();
    for output in outputs {
        if !output.attached_to_desktop {
            continue;
        }
        let width_i64 = i64::from(output.right) - i64::from(output.left);
        let height_i64 = i64::from(output.bottom) - i64::from(output.top);
        if width_i64 <= 0 || height_i64 <= 0 {
            continue;
        }
        let Ok(width) = u32::try_from(width_i64) else {
            continue;
        };
        let Ok(height) = u32::try_from(height_i64) else {
            continue;
        };
        let monitor_id = (monitors.len() as u32).saturating_add(1);
        let name = if output.name.trim().is_empty() {
            format!(
                "Windows-DXGI-{}-{}",
                output.adapter_index, output.output_index
            )
        } else {
            output.name.clone()
        };
        monitors.push(MonitorInfo {
            monitor_id,
            name,
            x: output.left,
            y: output.top,
            width,
            height,
            scale_factor: 1.0,
            refresh_rate_hz: output.refresh_rate_hz.clamp(1, 500),
            is_primary: output.left == 0 && output.top == 0,
        });
    }
    if !monitors.is_empty() && !monitors.iter().any(|m| m.is_primary) {
        monitors[0].is_primary = true;
    }
    monitors
}

/// Formats a Windows DXGI [`MonitorInfo`] slice for human-readable CLI output.
pub fn format_windows_monitor_list(monitors: &[MonitorInfo]) -> String {
    if monitors.is_empty() {
        return "no Windows DXGI outputs found".to_string();
    }
    monitors
        .iter()
        .enumerate()
        .map(|(idx, monitor)| {
            let primary = if monitor.is_primary { " (primary)" } else { "" };
            format!(
                "{idx}: {} {}x{}{:+}{:+} @{}Hz{primary}",
                monitor.name,
                monitor.width,
                monitor.height,
                monitor.x,
                monitor.y,
                monitor.refresh_rate_hz,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Candidate Windows GDI display mode (`EnumDisplaySettingsW`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32DisplayMode {
    pub width: u32,
    pub height: u32,
    pub bits_per_pel: u32,
    pub refresh_rate_hz: u32,
}

/// Selects the highest-refresh 32-bpp Windows display mode matching `target_width` x `target_height`.
///
/// Uses deterministic first-seen tie-breaking when multiple modes share the highest refresh rate.
/// Returns `None` if no exact 32-bpp match exists.
pub fn select_best_win32_display_mode(
    modes: &[Win32DisplayMode],
    target_width: u32,
    target_height: u32,
) -> Option<Win32DisplayMode> {
    let mut best: Option<Win32DisplayMode> = None;
    for &mode in modes {
        if mode.bits_per_pel != 32 || mode.width != target_width || mode.height != target_height {
            continue;
        }
        match best {
            Some(current) if mode.refresh_rate_hz <= current.refresh_rate_hz => {}
            _ => best = Some(mode),
        }
    }
    best
}

/// Authoritative post-resize geometry and scale factor resolved from enumerated Windows outputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedDxgiMonitorState {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: u32,
    pub scale_factor: f32,
}

/// Validates that a live DXGI resize request targets the currently captured monitor and resolves
/// its DXGI output index.
///
/// `requested_monitor_id == 0` targets the currently captured monitor by convention. Any non-zero
/// `requested_monitor_id` that does not match `captured_display_id` is rejected so a single-output
/// capturer never mutates an uncaptured physical display.
pub fn resolve_dxgi_resize_target_index(
    requested_monitor_id: u32,
    captured_display_id: u32,
    target_output_index: usize,
) -> std::result::Result<usize, String> {
    if requested_monitor_id == 0 || requested_monitor_id == captured_display_id {
        Ok(target_output_index)
    } else {
        Err(format!(
            "Windows DXGI live resize rejected: requested monitor_id={requested_monitor_id} does not match captured display_id={captured_display_id}"
        ))
    }
}

/// Resolves the authoritative post-resize geometry and scale factor for the captured DXGI monitor
/// from freshly enumerated Windows outputs, falling back to `fallback` when absent.
pub fn resolve_refreshed_dxgi_monitor_state(
    refreshed_monitors: &[MonitorInfo],
    display_id: u32,
    target_output_index: usize,
    fallback: ResolvedDxgiMonitorState,
) -> ResolvedDxgiMonitorState {
    if let Some(selected) = refreshed_monitors
        .iter()
        .find(|m| m.monitor_id == display_id)
        .or_else(|| refreshed_monitors.get(target_output_index))
    {
        ResolvedDxgiMonitorState {
            origin_x: selected.x,
            origin_y: selected.y,
            width: selected.width,
            height: selected.height,
            refresh_rate_hz: selected.refresh_rate_hz,
            scale_factor: selected.scale_factor,
        }
    } else {
        fallback
    }
}

/// Enumerates all desktop-attached Windows DXGI outputs across all adapters.
///
/// On non-Windows platforms this fails closed with an error.
pub fn enumerate_windows_outputs() -> Result<Vec<MonitorInfo>> {
    #[cfg(target_os = "windows")]
    {
        let entries = enumerate_dxgi_adapters_and_outputs()?;
        let descs: Vec<DxgiOutputDesc> = entries.into_iter().map(|(_, _, desc)| desc).collect();
        Ok(build_dxgi_monitor_list(&descs))
    }
    #[cfg(not(target_os = "windows"))]
    {
        bail!("Windows DXGI output enumeration is only available on Windows")
    }
}

#[cfg(target_os = "windows")]
fn decode_win32_device_name(raw: &[u16]) -> String {
    let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..len])
}

#[cfg(target_os = "windows")]
fn query_output_refresh_rate_hz(device_name_utf16: &[u16; 32]) -> u32 {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    use windows::core::PCWSTR;

    let mut devmode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `device_name_utf16` is a valid null-terminated UTF-16 `DXGI_OUTPUT_DESC.DeviceName`
    // buffer and `&mut devmode` points to a properly sized `DEVMODEW` struct.
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(device_name_utf16.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut devmode,
        )
        .as_bool()
    };
    if ok && devmode.dmDisplayFrequency > 0 {
        devmode.dmDisplayFrequency.clamp(1, 500)
    } else {
        60
    }
}

#[cfg(target_os = "windows")]
fn enumerate_dxgi_adapters_and_outputs() -> Result<
    Vec<(
        windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
        windows::Win32::Graphics::Dxgi::IDXGIOutput,
        DxgiOutputDesc,
    )>,
> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIFactory1};

    // SAFETY: `CreateDXGIFactory1` creates a COM-managed `IDXGIFactory1` interface pointer.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
        .map_err(|err| anyhow!("CreateDXGIFactory1 failed: {err}"))?;

    let mut results = Vec::new();
    let mut adapter_index = 0u32;
    loop {
        // SAFETY: `factory` is a valid COM `IDXGIFactory1`; `EnumAdapters1` returns
        // `DXGI_ERROR_NOT_FOUND` once all adapters have been enumerated.
        let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(adapter) => adapter,
            Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(err) => {
                bail!("IDXGIFactory1::EnumAdapters1({adapter_index}) failed: {err}");
            }
        };

        let mut output_index = 0u32;
        loop {
            // SAFETY: `adapter` is a valid COM `IDXGIAdapter1`; `EnumOutputs` returns
            // `DXGI_ERROR_NOT_FOUND` once all outputs on this adapter have been enumerated.
            let output = match unsafe { adapter.EnumOutputs(output_index) } {
                Ok(output) => output,
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(err) => {
                    bail!(
                        "IDXGIAdapter1::EnumOutputs({output_index}) on adapter {adapter_index} failed: {err}"
                    );
                }
            };

            // SAFETY: `output` is a valid COM `IDXGIOutput`.
            let desc = unsafe { output.GetDesc() }.map_err(|err| {
                anyhow!(
                    "IDXGIOutput::GetDesc failed for adapter {adapter_index} output {output_index}: {err}"
                )
            })?;

            let refresh_rate_hz = query_output_refresh_rate_hz(&desc.DeviceName);
            let output_desc = DxgiOutputDesc {
                adapter_index,
                output_index,
                name: decode_win32_device_name(&desc.DeviceName),
                left: desc.DesktopCoordinates.left,
                top: desc.DesktopCoordinates.top,
                right: desc.DesktopCoordinates.right,
                bottom: desc.DesktopCoordinates.bottom,
                refresh_rate_hz,
                attached_to_desktop: desc.AttachedToDesktop.as_bool(),
            };
            results.push((adapter.clone(), output, output_desc));
            output_index = output_index.saturating_add(1);
        }
        adapter_index = adapter_index.saturating_add(1);
    }

    Ok(results)
}

#[cfg(target_os = "windows")]
struct DxgiFrameGuard {
    duplication: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
}

#[cfg(target_os = "windows")]
impl Drop for DxgiFrameGuard {
    fn drop(&mut self) {
        // SAFETY: `DxgiFrameGuard` is created exclusively after a successful
        // `IDXGIOutputDuplication::AcquireNextFrame` call, ensuring a 1:1 `ReleaseFrame` pair.
        let _ = unsafe { self.duplication.ReleaseFrame() };
    }
}

#[cfg(target_os = "windows")]
struct D3d11MapGuard<'a> {
    context: &'a windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    resource: &'a windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
}

#[cfg(target_os = "windows")]
impl Drop for D3d11MapGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `D3d11MapGuard` is created exclusively after a successful
        // `ID3D11DeviceContext::Map` on subresource 0 of `self.resource`.
        unsafe { self.context.Unmap(self.resource, 0) };
    }
}

#[cfg(target_os = "windows")]
struct DxgiLiveSession {
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    duplication: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
    staging_width: u32,
    staging_height: u32,
    last_frame: Option<(u32, u32, Vec<u8>)>,
}

#[cfg(target_os = "windows")]
impl DxgiLiveSession {
    fn open(target_output_index: usize) -> Result<(Self, Vec<MonitorInfo>, MonitorInfo, bool)> {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
            ID3D11DeviceContext,
        };
        use windows::Win32::Graphics::Dxgi::{IDXGIOutput1, IDXGIOutputDuplication};
        use windows::core::Interface;

        let all_entries = enumerate_dxgi_adapters_and_outputs()?;
        let all_descs: Vec<DxgiOutputDesc> =
            all_entries.iter().map(|(_, _, d)| d.clone()).collect();
        let monitors = build_dxgi_monitor_list(&all_descs);

        let attached_entries: Vec<_> = all_entries
            .into_iter()
            .filter(|(_, _, d)| {
                d.attached_to_desktop
                    && i64::from(d.right) - i64::from(d.left) > 0
                    && i64::from(d.bottom) - i64::from(d.top) > 0
            })
            .collect();

        let Some((adapter, output, _)) = attached_entries.get(target_output_index) else {
            bail!(
                "Windows DXGI output index {target_output_index} out of range ({} desktop-attached outputs found)",
                attached_entries.len()
            );
        };
        let Some(selected_monitor) = monitors.get(target_output_index).cloned() else {
            bail!(
                "Windows DXGI monitor index {target_output_index} out of range ({} monitors)",
                monitors.len()
            );
        };

        let mut d3d_device: Option<ID3D11Device> = None;
        let mut d3d_context: Option<ID3D11DeviceContext> = None;
        // SAFETY: `adapter` is a valid COM `IDXGIAdapter1`; `D3D_DRIVER_TYPE_UNKNOWN` is required
        // by D3D11 when supplying a non-null adapter. Output COM pointers are initialized by D3D11.
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )
        }
        .map_err(|err| {
            anyhow!("D3D11CreateDevice failed for DXGI output {target_output_index}: {err}")
        })?;

        let device = d3d_device
            .ok_or_else(|| anyhow!("D3D11CreateDevice succeeded without returning ID3D11Device"))?;
        let context = d3d_context.ok_or_else(|| {
            anyhow!("D3D11CreateDevice succeeded without returning ID3D11DeviceContext")
        })?;

        let output1: IDXGIOutput1 = output
            .cast()
            .map_err(|err| anyhow!("IDXGIOutput::cast::<IDXGIOutput1> failed: {err}"))?;

        // SAFETY: `output1` and `device` are valid COM objects on the same DXGI adapter.
        let duplication: IDXGIOutputDuplication = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|err| {
                anyhow!(
                    "IDXGIOutput1::DuplicateOutput failed for output {target_output_index}: {err}"
                )
            })?;

        // SAFETY: `duplication` is a valid COM `IDXGIOutputDuplication`.
        let dupl_desc = unsafe { duplication.GetDesc() };
        let sysmem = dupl_desc.DesktopImageInSystemMemory.as_bool();

        let session = Self {
            device,
            context,
            duplication,
            staging: None,
            staging_width: 0,
            staging_height: 0,
            last_frame: None,
        };
        Ok((session, monitors, selected_monitor, sysmem))
    }

    fn ensure_staging_texture(
        &mut self,
        tex_desc: &windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC,
    ) -> Result<&windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

        let needs_recreate = self.staging.is_none()
            || self.staging_width != tex_desc.Width
            || self.staging_height != tex_desc.Height;

        if needs_recreate {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: tex_desc.Width,
                Height: tex_desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: tex_desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging_tex: Option<ID3D11Texture2D> = None;
            // SAFETY: `self.device` is a valid COM `ID3D11Device` and `staging_desc` is a valid
            // `D3D11_TEXTURE2D_DESC` for a CPU-readable staging texture.
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))
            }
            .map_err(|err| {
                anyhow!(
                    "ID3D11Device::CreateTexture2D staging ({}x{}) failed: {err}",
                    tex_desc.Width,
                    tex_desc.Height
                )
            })?;
            let staging_tex = staging_tex.ok_or_else(|| {
                anyhow!("ID3D11Device::CreateTexture2D succeeded without returning ID3D11Texture2D")
            })?;
            self.staging = Some(staging_tex);
            self.staging_width = tex_desc.Width;
            self.staging_height = tex_desc.Height;
        }

        self.staging
            .as_ref()
            .ok_or_else(|| anyhow!("DXGI staging texture missing after allocation"))
    }
}

/// Probe result returned by [`WindowsDxgiCapturer::probe_windows_dxgi_output`].
#[derive(Debug, Clone, Copy)]
struct DxgiProbeOutcome {
    duplication_available: bool,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
    refresh_rate_hz: u32,
    desktop_image_in_system_memory: bool,
    interfaces_probed: (&'static str, &'static str),
}

/// Windows `DXGI Desktop Duplication` (`IDXGIOutputDuplication` + `ID3D11Device`) frame capturer.
pub struct WindowsDxgiCapturer {
    display_id: u32,
    origin_x: i32,
    origin_y: i32,
    surface: WindowsDxgiSurfaceDescriptor,
    refresh_rate_hz: u32,
    scale_factor: f32,
    frame_counter: u64,
    start_time: Instant,
    dxgi_duplication_available: bool,
    dxgi_interfaces_probed: (&'static str, &'static str),
    monitors: Vec<MonitorInfo>,
    live_mode: bool,
    #[cfg(target_os = "windows")]
    target_output_index: usize,
    #[cfg(target_os = "windows")]
    live_session: Option<DxgiLiveSession>,
}

impl WindowsDxgiCapturer {
    /// Initializes the Windows DXGI capturer with headless fallback, probing `CreateDXGIFactory1` /
    /// `IDXGIAdapter1` / `IDXGIOutput1::DuplicateOutput` on Windows and constructing a
    /// [`WindowsDxgiSurfaceDescriptor`] for the detected or requested dimensions.
    pub fn new(display_id: u32, fallback_width: u32, fallback_height: u32) -> Result<Self> {
        if fallback_width == 0 || fallback_height == 0 {
            bail!(
                "Invalid WindowsDxgiCapturer dimensions: {}x{}",
                fallback_width,
                fallback_height
            );
        }

        let output_index = display_id.saturating_sub(1);
        let probed = Self::probe_windows_dxgi_output(output_index, fallback_width, fallback_height);

        let mut surface =
            WindowsDxgiSurfaceDescriptor::new_bgra8(output_index, probed.width, probed.height)?;
        surface.desktop_image_in_system_memory = probed.desktop_image_in_system_memory;

        info!(
            display_id,
            output_index,
            origin_x = probed.origin_x,
            origin_y = probed.origin_y,
            width = probed.width,
            height = probed.height,
            refresh_rate_hz = probed.refresh_rate_hz,
            dxgi_duplication_available = probed.duplication_available,
            duplication_interface = probed.interfaces_probed.0,
            texture_interface = probed.interfaces_probed.1,
            "Initialized Windows DXGI Desktop Duplication D3D11 frame capturer"
        );

        Ok(Self {
            display_id,
            origin_x: probed.origin_x,
            origin_y: probed.origin_y,
            surface,
            refresh_rate_hz: probed.refresh_rate_hz,
            scale_factor: 1.0,
            frame_counter: 0,
            start_time: Instant::now(),
            dxgi_duplication_available: probed.duplication_available,
            dxgi_interfaces_probed: probed.interfaces_probed,
            monitors: Vec::new(),
            live_mode: false,
            #[cfg(target_os = "windows")]
            target_output_index: output_index as usize,
            #[cfg(target_os = "windows")]
            live_session: None,
        })
    }

    /// Opens a live fail-closed Windows DXGI Desktop Duplication capture session for the
    /// desktop-attached output at `output_index` across all DXGI adapters.
    ///
    /// On non-Windows platforms this always returns `Err`.
    pub fn connect_live(output_index: usize) -> Result<Self> {
        #[cfg(target_os = "windows")]
        {
            let (session, monitors, selected, sysmem) = DxgiLiveSession::open(output_index)?;
            let mut surface = WindowsDxgiSurfaceDescriptor::new_bgra8(
                output_index as u32,
                selected.width,
                selected.height,
            )?;
            surface.is_shared_nt_handle = false;
            surface.desktop_image_in_system_memory = sysmem;

            info!(
                display_id = selected.monitor_id,
                output_index,
                origin_x = selected.x,
                origin_y = selected.y,
                width = selected.width,
                height = selected.height,
                refresh_rate_hz = selected.refresh_rate_hz,
                monitor_count = monitors.len(),
                desktop_image_in_system_memory = sysmem,
                "Connected live Windows DXGI Desktop Duplication capturer"
            );

            Ok(Self {
                display_id: selected.monitor_id,
                origin_x: selected.x,
                origin_y: selected.y,
                surface,
                refresh_rate_hz: selected.refresh_rate_hz,
                scale_factor: selected.scale_factor,
                frame_counter: 0,
                start_time: Instant::now(),
                dxgi_duplication_available: true,
                dxgi_interfaces_probed: ("IDXGIOutputDuplication", "ID3D11Texture2D"),
                monitors,
                live_mode: true,
                target_output_index: output_index,
                live_session: Some(session),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = output_index;
            bail!("Windows DXGI live capture is only available on Windows")
        }
    }

    /// Returns the active capture width in pixels.
    pub fn width(&self) -> u32 {
        self.surface.width
    }

    /// Returns the active capture height in pixels.
    pub fn height(&self) -> u32 {
        self.surface.height
    }

    /// Returns a reference to the active [`WindowsDxgiSurfaceDescriptor`].
    pub fn surface(&self) -> &WindowsDxgiSurfaceDescriptor {
        &self.surface
    }

    /// Returns the primary DXGI / D3D11 COM interface names targeted by this capturer.
    pub fn dxgi_interfaces(&self) -> (&'static str, &'static str) {
        self.dxgi_interfaces_probed
    }

    fn probe_windows_dxgi_output(
        output_index: u32,
        fallback_width: u32,
        fallback_height: u32,
    ) -> DxgiProbeOutcome {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::HMODULE;
            use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
            use windows::Win32::Graphics::Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
            };
            use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM};
            use windows::Win32::Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1,
                IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
            };
            use windows::core::Interface;

            // Verify locked windows 0.62.2 DXGI and Direct3D11 COM types & constants at compile time.
            let _ = core::any::type_name::<ID3D11Device>();
            let _ = core::any::type_name::<ID3D11DeviceContext>();
            let _ = core::any::type_name::<ID3D11Texture2D>();
            let _ = core::any::type_name::<D3D11_TEXTURE2D_DESC>();
            let _ = core::any::type_name::<IDXGIOutput1>();
            let _ = core::any::type_name::<IDXGIOutputDuplication>();
            let _ = core::any::type_name::<DXGI_OUTDUPL_FRAME_INFO>();
            let _ = (
                D3D11_SDK_VERSION,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                DXGI_FORMAT(DXGI_FORMAT_B8G8R8A8_UNORM.0),
            );

            // SAFETY: `CreateDXGIFactory1`, `IDXGIFactory1::EnumAdapters1`, `IDXGIAdapter1::EnumOutputs`,
            // `IDXGIOutput::GetDesc`, `D3D11CreateDevice`, and `IDXGIOutput1::DuplicateOutput` are standard
            // Win32 DXGI / Direct3D 11 COM functions. `D3D11CreateDevice` is called with
            // `D3D_DRIVER_TYPE_UNKNOWN` as required by the D3D11 specification whenever a non-null
            // `IDXGIAdapter` is passed. All COM interface pointers are managed via RAII smart pointers.
            let probed = unsafe {
                CreateDXGIFactory1::<IDXGIFactory1>()
                    .ok()
                    .and_then(|factory: IDXGIFactory1| factory.EnumAdapters1(0).ok())
                    .and_then(|adapter: IDXGIAdapter1| {
                        let output: IDXGIOutput = adapter.EnumOutputs(output_index).ok()?;
                        let desc = output.GetDesc().ok()?;

                        let mut d3d_device: Option<ID3D11Device> = None;
                        let mut d3d_context: Option<ID3D11DeviceContext> = None;
                        let created = D3D11CreateDevice(
                            &adapter,
                            D3D_DRIVER_TYPE_UNKNOWN,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut d3d_device),
                            None,
                            Some(&mut d3d_context),
                        )
                        .is_ok();
                        let dupl_desc = if created {
                            d3d_device.and_then(|device| {
                                let output1: IDXGIOutput1 = output.cast().ok()?;
                                let dupl: IDXGIOutputDuplication =
                                    output1.DuplicateOutput(&device).ok()?;
                                Some(dupl.GetDesc())
                            })
                        } else {
                            None
                        };

                        Some((desc, dupl_desc))
                    })
            };

            if let Some((desc, dupl_desc)) = probed {
                let coords = desc.DesktopCoordinates;
                let w = coords.right.saturating_sub(coords.left).max(0) as u32;
                let h = coords.bottom.saturating_sub(coords.top).max(0) as u32;
                let (duplication_available, sysmem, refresh_hz) = if let Some(dd) = dupl_desc {
                    let num = dd.ModeDesc.RefreshRate.Numerator;
                    let den = dd.ModeDesc.RefreshRate.Denominator.max(1);
                    let hz = (num / den).clamp(1, 500);
                    (true, dd.DesktopImageInSystemMemory.as_bool(), hz)
                } else {
                    (false, false, 60)
                };
                if w > 0 && h > 0 {
                    let (resolved_w, resolved_h) = if duplication_available {
                        (w, h)
                    } else {
                        (w.max(fallback_width), h.max(fallback_height))
                    };
                    return DxgiProbeOutcome {
                        duplication_available,
                        origin_x: coords.left,
                        origin_y: coords.top,
                        width: resolved_w,
                        height: resolved_h,
                        refresh_rate_hz: refresh_hz,
                        desktop_image_in_system_memory: sysmem,
                        interfaces_probed: ("IDXGIOutputDuplication", "ID3D11Texture2D"),
                    };
                }
            }

            DxgiProbeOutcome {
                duplication_available: false,
                origin_x: 0,
                origin_y: 0,
                width: fallback_width,
                height: fallback_height,
                refresh_rate_hz: 60,
                desktop_image_in_system_memory: false,
                interfaces_probed: ("IDXGIOutputDuplication", "ID3D11Texture2D"),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = output_index;
            DxgiProbeOutcome {
                duplication_available: false,
                origin_x: 0,
                origin_y: 0,
                width: fallback_width,
                height: fallback_height,
                refresh_rate_hz: 60,
                desktop_image_in_system_memory: false,
                interfaces_probed: ("IDXGIOutputDuplication", "ID3D11Texture2D"),
            }
        }
    }
}

impl FrameCapturer for WindowsDxgiCapturer {
    fn backend_type(&self) -> CaptureBackendType {
        CaptureBackendType::WindowsDxgi
    }

    fn is_live_display(&self) -> bool {
        self.dxgi_duplication_available
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
        if !self.monitors.is_empty() {
            return Ok(self.monitors.clone());
        }
        Ok(vec![MonitorInfo {
            monitor_id: self.display_id,
            name: format!("Windows-DXGI-Output-{}", self.surface.output_index),
            x: self.origin_x,
            y: self.origin_y,
            width: self.surface.width,
            height: self.surface.height,
            scale_factor: self.scale_factor,
            refresh_rate_hz: self.refresh_rate_hz,
            is_primary: self.display_id == 1,
        }])
    }

    fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
        if self.live_mode {
            #[cfg(target_os = "windows")]
            {
                return self.capture_live_frame();
            }
            #[cfg(not(target_os = "windows"))]
            {
                bail!("Windows DXGI live capture is only available on Windows");
            }
        }

        self.frame_counter += 1;
        let stride = self.surface.subresources[0].row_pitch;
        let payload_len = (stride as usize)
            .saturating_mul(self.surface.height as usize)
            .min(64 * 1024);

        debug!(
            frame_index = self.frame_counter,
            display_id = self.display_id,
            output_index = self.surface.output_index,
            live = self.dxgi_duplication_available,
            "Captured Windows DXGI Desktop Duplication D3D11 frame"
        );

        Ok(CapturedFrame {
            frame_index: self.frame_counter,
            timestamp_us: self.start_time.elapsed().as_micros() as u64,
            display_id: self.display_id,
            width: self.surface.width,
            height: self.surface.height,
            stride,
            pixel_format: self.surface.pixel_format,
            data: vec![0x7F; payload_len],
            is_dmabuf_or_metal_handle: self.surface.is_shared_nt_handle,
        })
    }

    fn apply_resize_request(
        &mut self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<ResizeOutcome> {
        let (width, height, _scale_factor) =
            validate_and_normalize_resize_request(width, height, scale_factor)?;

        if !self.live_mode {
            return Ok(ResizeOutcome::Unsupported(
                "Windows DXGI non-live stand-in capturer does not modify OS display settings"
                    .to_string(),
            ));
        }

        #[cfg(target_os = "windows")]
        {
            self.apply_live_resize_request(monitor_id, width, height)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (monitor_id, width, height);
            Ok(ResizeOutcome::Unsupported(
                "Windows DXGI live display resize is only available on Windows".to_string(),
            ))
        }
    }
}

#[cfg(target_os = "windows")]
impl WindowsDxgiCapturer {
    fn apply_live_resize_request(
        &mut self,
        monitor_id: u32,
        width: u32,
        height: u32,
    ) -> Result<ResizeOutcome> {
        use windows::Win32::Graphics::Gdi::{
            CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL,
            DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_DISPLAY_SETTINGS_MODE,
            EnumDisplaySettingsW,
        };
        use windows::core::PCWSTR;

        let target_idx = match resolve_dxgi_resize_target_index(
            monitor_id,
            self.display_id,
            self.target_output_index,
        ) {
            Ok(idx) => idx,
            Err(reason) => return Ok(ResizeOutcome::Unsupported(reason)),
        };

        let entries = enumerate_dxgi_adapters_and_outputs()?;
        let attached: Vec<_> = entries
            .into_iter()
            .filter(|(_, _, desc)| {
                desc.attached_to_desktop && desc.right > desc.left && desc.bottom > desc.top
            })
            .collect();

        let Some((_, target_output, _)) = attached.get(target_idx) else {
            return Ok(ResizeOutcome::Unsupported(format!(
                "Windows DXGI output index {target_idx} (monitor_id={monitor_id}) not found"
            )));
        };

        // SAFETY: `target_output` is a valid COM `IDXGIOutput` returned by `EnumOutputs`.
        let dxgi_desc = unsafe { target_output.GetDesc() }
            .map_err(|err| anyhow!("IDXGIOutput::GetDesc failed during resize: {err}"))?;
        let device_name_utf16 = dxgi_desc.DeviceName;
        let device_name = decode_win32_device_name(&device_name_utf16);

        let mut modes = Vec::new();
        let mut mode_num = 0u32;
        loop {
            let mut devmode = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            // SAFETY: `device_name_utf16` is a valid null-terminated UTF-16
            // `DXGI_OUTPUT_DESC.DeviceName` buffer and `&mut devmode` points to a properly
            // sized `DEVMODEW` struct.
            let ok = unsafe {
                EnumDisplaySettingsW(
                    PCWSTR(device_name_utf16.as_ptr()),
                    ENUM_DISPLAY_SETTINGS_MODE(mode_num),
                    &mut devmode,
                )
                .as_bool()
            };
            if !ok {
                break;
            }
            modes.push(Win32DisplayMode {
                width: devmode.dmPelsWidth,
                height: devmode.dmPelsHeight,
                bits_per_pel: devmode.dmBitsPerPel,
                refresh_rate_hz: devmode.dmDisplayFrequency,
            });
            mode_num = mode_num.saturating_add(1);
        }

        let Some(best_mode) = select_best_win32_display_mode(&modes, width, height) else {
            return Ok(ResizeOutcome::Unsupported(format!(
                "no matching 32-bpp Windows display mode for {width}x{height} on {device_name}"
            )));
        };

        let desired = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY,
            dmPelsWidth: best_mode.width,
            dmPelsHeight: best_mode.height,
            dmBitsPerPel: best_mode.bits_per_pel,
            dmDisplayFrequency: best_mode.refresh_rate_hz,
            ..Default::default()
        };

        // SAFETY: `device_name_utf16` is a valid null-terminated UTF-16
        // `DXGI_OUTPUT_DESC.DeviceName` buffer, `&desired` points to a properly sized
        // `DEVMODEW` with `dmFields` populated, and `CDS_TYPE(0)` requests a non-persistent
        // dynamic mode switch without modifying the registry.
        let status = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(device_name_utf16.as_ptr()),
                Some(&desired as *const DEVMODEW),
                None,
                CDS_TYPE(0),
                None,
            )
        };
        if status != DISP_CHANGE_SUCCESSFUL {
            return Ok(ResizeOutcome::Unsupported(format!(
                "ChangeDisplaySettingsExW failed for {}x{}@{}Hz on {device_name} (status={})",
                best_mode.width, best_mode.height, best_mode.refresh_rate_hz, status.0
            )));
        }

        // Drop stale DXGI duplication session so the next capture re-acquires at the new mode.
        self.live_session = None;

        let refreshed_monitors = enumerate_windows_outputs()?;
        let fallback = ResolvedDxgiMonitorState {
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            width: best_mode.width,
            height: best_mode.height,
            refresh_rate_hz: best_mode.refresh_rate_hz.clamp(1, 500),
            scale_factor: self.scale_factor,
        };
        let next_state = resolve_refreshed_dxgi_monitor_state(
            &refreshed_monitors,
            self.display_id,
            self.target_output_index,
            fallback,
        );

        let mut next_surface = WindowsDxgiSurfaceDescriptor::new_bgra8(
            self.surface.output_index,
            next_state.width,
            next_state.height,
        )?;
        next_surface.is_shared_nt_handle = self.surface.is_shared_nt_handle;
        next_surface.desktop_image_in_system_memory = self.surface.desktop_image_in_system_memory;

        self.origin_x = next_state.origin_x;
        self.origin_y = next_state.origin_y;
        self.surface = next_surface;
        self.refresh_rate_hz = next_state.refresh_rate_hz;
        self.scale_factor = next_state.scale_factor;
        self.monitors = refreshed_monitors;

        Ok(ResizeOutcome::Applied(self.monitors.clone()))
    }

    fn reinitialize_live_session(&mut self, cached: Option<(u32, u32, Vec<u8>)>) -> Result<()> {
        // Drop stale DXGI/D3D11 COM handles before creating a fresh duplication session.
        self.live_session = None;
        let (mut new_session, monitors, selected, sysmem) =
            DxgiLiveSession::open(self.target_output_index)?;
        new_session.last_frame = cached;

        let mut surface = WindowsDxgiSurfaceDescriptor::new_bgra8(
            self.target_output_index as u32,
            selected.width,
            selected.height,
        )?;
        surface.is_shared_nt_handle = false;
        surface.desktop_image_in_system_memory = sysmem;

        self.display_id = selected.monitor_id;
        self.origin_x = selected.x;
        self.origin_y = selected.y;
        self.refresh_rate_hz = selected.refresh_rate_hz;
        self.scale_factor = selected.scale_factor;
        self.surface = surface;
        self.monitors = monitors;
        self.dxgi_duplication_available = true;
        self.live_session = Some(new_session);
        Ok(())
    }

    fn capture_live_frame(&mut self) -> Result<CapturedFrame> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, ID3D11Texture2D,
        };
        use windows::Win32::Graphics::Dxgi::{DXGI_OUTDUPL_FRAME_INFO, IDXGIResource};
        use windows::core::Interface;

        const MAX_INITIAL_TIMEOUT_RETRIES: u32 = 30;
        let mut recovery_attempts = 0u32;
        let mut initial_timeout_attempts = 0u32;

        loop {
            if self.live_session.is_none() {
                recovery_attempts = recovery_attempts.saturating_add(1);
                if recovery_attempts > MAX_DXGI_RECOVERY_ATTEMPTS {
                    bail!(
                        "Windows DXGI output duplication unavailable after {} recovery attempts",
                        MAX_DXGI_RECOVERY_ATTEMPTS
                    );
                }
                if let Err(err) = self.reinitialize_live_session(None) {
                    if recovery_attempts >= MAX_DXGI_RECOVERY_ATTEMPTS {
                        return Err(err);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                continue;
            }

            let acquire_outcome = {
                let session = self
                    .live_session
                    .as_mut()
                    .ok_or_else(|| anyhow!("Windows DXGI live session missing"))?;
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_resource: Option<IDXGIResource> = None;

                // SAFETY: `session.duplication` is a valid COM `IDXGIOutputDuplication`, and
                // `&mut frame_info` and `&mut desktop_resource` are valid writable out-parameters.
                let res = unsafe {
                    session.duplication.AcquireNextFrame(
                        DXGI_ACQUIRE_TIMEOUT_MS,
                        &mut frame_info,
                        &mut desktop_resource,
                    )
                };
                let hr = match res {
                    Ok(()) => 0,
                    Err(err) => err.code().0,
                };
                (classify_dxgi_acquire_hresult(hr), hr, desktop_resource)
            };

            match acquire_outcome {
                (DxgiAcquireOutcome::FrameReady, _, desktop_resource) => {
                    let (width, height, packed) = {
                        let session = self
                            .live_session
                            .as_mut()
                            .ok_or_else(|| anyhow!("Windows DXGI live session missing"))?;
                        let _frame_guard = DxgiFrameGuard {
                            duplication: session.duplication.clone(),
                        };
                        let resource = desktop_resource.ok_or_else(|| {
                            anyhow!("DXGI AcquireNextFrame succeeded without a desktop resource")
                        })?;
                        let acquired_tex: ID3D11Texture2D = resource.cast().map_err(|err| {
                            anyhow!("IDXGIResource::cast::<ID3D11Texture2D> failed: {err}")
                        })?;

                        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                        // SAFETY: `acquired_tex` is a valid COM `ID3D11Texture2D` and `&mut tex_desc`
                        // points to initialized writable memory.
                        unsafe { acquired_tex.GetDesc(&mut tex_desc) };
                        if tex_desc.Width == 0 || tex_desc.Height == 0 {
                            bail!(
                                "DXGI acquired texture has invalid dimensions: {}x{}",
                                tex_desc.Width,
                                tex_desc.Height
                            );
                        }

                        session.ensure_staging_texture(&tex_desc)?;
                        let packed = {
                            let staging = session
                                .staging
                                .as_ref()
                                .ok_or_else(|| anyhow!("DXGI staging texture unavailable"))?;

                            // SAFETY: `staging` and `acquired_tex` are valid `ID3D11Texture2D` resources
                            // with matching dimensions and format created on `session.device`.
                            unsafe { session.context.CopyResource(staging, &acquired_tex) };

                            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                            // SAFETY: `staging` is a `D3D11_USAGE_STAGING` texture with
                            // `D3D11_CPU_ACCESS_READ`; `&mut mapped` is a valid out-parameter.
                            unsafe {
                                session.context.Map(
                                    staging,
                                    0,
                                    D3D11_MAP_READ,
                                    0,
                                    Some(&mut mapped),
                                )
                            }
                            .map_err(|err| anyhow!("ID3D11DeviceContext::Map failed: {err}"))?;

                            let _map_guard = D3d11MapGuard {
                                context: &session.context,
                                resource: staging,
                            };
                            if mapped.pData.is_null() {
                                bail!("ID3D11DeviceContext::Map returned a null pData pointer");
                            }

                            let row_pitch = mapped.RowPitch as usize;
                            let height_usize = tex_desc.Height as usize;
                            let src_len = row_pitch.checked_mul(height_usize).ok_or_else(|| {
                                anyhow!("DXGI mapped subresource byte length overflow")
                            })?;
                            // SAFETY: `mapped.pData` is non-null and mapped for CPU read for the
                            // lifetime of `_map_guard` with at least `RowPitch * Height` readable bytes.
                            let src_slice = unsafe {
                                std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_len)
                            };
                            copy_dxgi_staging_rows(
                                src_slice,
                                row_pitch,
                                tex_desc.Width,
                                tex_desc.Height,
                                4,
                            )?
                        };
                        session.last_frame =
                            Some((tex_desc.Width, tex_desc.Height, packed.clone()));
                        (tex_desc.Width, tex_desc.Height, packed)
                    };

                    if self.surface.width != width || self.surface.height != height {
                        let mut updated = WindowsDxgiSurfaceDescriptor::new_bgra8(
                            self.target_output_index as u32,
                            width,
                            height,
                        )?;
                        updated.is_shared_nt_handle = false;
                        updated.desktop_image_in_system_memory =
                            self.surface.desktop_image_in_system_memory;
                        self.surface = updated;
                    }

                    self.frame_counter += 1;
                    debug!(
                        frame_index = self.frame_counter,
                        display_id = self.display_id,
                        width,
                        height,
                        "Captured live Windows DXGI Desktop Duplication frame"
                    );
                    return Ok(CapturedFrame {
                        frame_index: self.frame_counter,
                        timestamp_us: self.start_time.elapsed().as_micros() as u64,
                        display_id: self.display_id,
                        width,
                        height,
                        stride: width.saturating_mul(4),
                        pixel_format: PixelFormat::Bgra8,
                        data: packed,
                        is_dmabuf_or_metal_handle: false,
                    });
                }
                (DxgiAcquireOutcome::Timeout, _, _) => {
                    if let Some((width, height, cached)) = self
                        .live_session
                        .as_ref()
                        .and_then(|s| s.last_frame.clone())
                    {
                        self.frame_counter += 1;
                        return Ok(CapturedFrame {
                            frame_index: self.frame_counter,
                            timestamp_us: self.start_time.elapsed().as_micros() as u64,
                            display_id: self.display_id,
                            width,
                            height,
                            stride: width.saturating_mul(4),
                            pixel_format: PixelFormat::Bgra8,
                            data: cached,
                            is_dmabuf_or_metal_handle: false,
                        });
                    }
                    initial_timeout_attempts = initial_timeout_attempts.saturating_add(1);
                    if initial_timeout_attempts >= MAX_INITIAL_TIMEOUT_RETRIES {
                        bail!(
                            "Timed out waiting for initial Windows DXGI desktop frame after {initial_timeout_attempts} attempts"
                        );
                    }
                }
                (DxgiAcquireOutcome::AccessLost, hr, _) => {
                    recovery_attempts = recovery_attempts.saturating_add(1);
                    if recovery_attempts > MAX_DXGI_RECOVERY_ATTEMPTS {
                        bail!(
                            "Windows DXGI output duplication lost (HRESULT 0x{:08X}) and failed to recover after {} attempts",
                            hr as u32,
                            MAX_DXGI_RECOVERY_ATTEMPTS
                        );
                    }
                    let cached = self.live_session.as_mut().and_then(|s| s.last_frame.take());
                    if let Err(err) = self.reinitialize_live_session(cached) {
                        if recovery_attempts >= MAX_DXGI_RECOVERY_ATTEMPTS {
                            return Err(err).map_err(|e| {
                                anyhow!(
                                    "Windows DXGI output duplication recovery failed after {} attempts (last HRESULT 0x{:08X}): {e}",
                                    MAX_DXGI_RECOVERY_ATTEMPTS,
                                    hr as u32
                                )
                            });
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
                (DxgiAcquireOutcome::Fatal(code), _, _) => {
                    bail!(
                        "Windows DXGI AcquireNextFrame failed with fatal HRESULT 0x{:08X}",
                        code as u32
                    );
                }
            }
        }
    }
}

/// Global Win32 virtual desktop bounding rectangle across all attached monitors.
///
/// `origin_x` and `origin_y` may be negative when a secondary monitor sits to the left of or
/// above the primary display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32VirtualDesktopBounds {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
}

/// Active multi-monitor output layout tracked by [`WindowsSendInputInjector`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Win32OutputLayout {
    pub monitors: Vec<MonitorInfo>,
    pub active_monitor_id: u32,
    pub virtual_desktop: Option<Win32VirtualDesktopBounds>,
}

/// Resolved Win32 keyboard translation for a single key event (`KEYBDINPUT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32KeyMapping {
    pub virtual_key: u16,
    pub scan_code: u16,
    pub is_extended: bool,
}

/// Strongly-typed representation of a single Win32 `INPUT` structure (`INPUT_MOUSE` or `INPUT_KEYBOARD`)
/// ready for submission via `SendInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslatedWin32Input {
    /// Win32 `MOUSEINPUT` entry (`INPUT_MOUSE`).
    Mouse {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        flags: u32,
    },
    /// Win32 `KEYBDINPUT` entry (`INPUT_KEYBOARD`).
    Keyboard {
        virtual_key: u16,
        scan_code: u16,
        flags: u32,
    },
}

/// Normalizes global virtual-desktop pixel coordinates `(x, y)` on a virtual desktop rooted at
/// `(origin_x, origin_y)` (which may be negative on multi-monitor setups where a secondary monitor
/// is positioned to the left of or above the primary monitor) with total dimensions
/// `desktop_width` x `desktop_height` into Win32 `0..=65535` coordinates for
/// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
pub fn normalize_win32_virtual_desktop_coords(
    x: f64,
    y: f64,
    origin_x: i32,
    origin_y: i32,
    desktop_width: u32,
    desktop_height: u32,
) -> (i32, i32) {
    let max_x = f64::from(desktop_width.saturating_sub(1).max(1));
    let max_y = f64::from(desktop_height.saturating_sub(1).max(1));

    let shifted_x = if x.is_finite() {
        (x - f64::from(origin_x)).clamp(0.0, max_x)
    } else {
        0.0
    };
    let shifted_y = if y.is_finite() {
        (y - f64::from(origin_y)).clamp(0.0, max_y)
    } else {
        0.0
    };

    let norm_x = ((shifted_x * 65535.0) / max_x).round() as i32;
    let norm_y = ((shifted_y * 65535.0) / max_y).round() as i32;
    (norm_x.clamp(0, 65535), norm_y.clamp(0, 65535))
}

/// Normalizes pixel coordinates `(x, y)` on a `(0, 0)`-rooted `screen_width` x `screen_height`
/// display into Win32 absolute virtual desktop coordinates (`0..=65535`) for `MOUSEEVENTF_ABSOLUTE`.
pub fn normalize_win32_absolute_coords(
    x: f64,
    y: f64,
    screen_width: u32,
    screen_height: u32,
) -> (i32, i32) {
    normalize_win32_virtual_desktop_coords(x, y, 0, 0, screen_width, screen_height)
}

/// Computes the bounding [`Win32VirtualDesktopBounds`] across all valid monitors in `monitors`.
///
/// Monitors with zero width or height are ignored. Returns `None` if no valid monitor exists.
pub fn compute_win32_virtual_desktop_bounds(
    monitors: &[MonitorInfo],
) -> Option<Win32VirtualDesktopBounds> {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut found = false;

    for monitor in monitors {
        if monitor.width == 0 || monitor.height == 0 {
            continue;
        }
        let left = i64::from(monitor.x);
        let top = i64::from(monitor.y);
        let right = left.saturating_add(i64::from(monitor.width));
        let bottom = top.saturating_add(i64::from(monitor.height));
        min_x = min_x.min(left);
        min_y = min_y.min(top);
        max_x = max_x.max(right);
        max_y = max_y.max(bottom);
        found = true;
    }

    if !found || max_x <= min_x || max_y <= min_y {
        return None;
    }

    let width = (max_x - min_x).clamp(1, i64::from(u32::MAX)) as u32;
    let height = (max_y - min_y).clamp(1, i64::from(u32::MAX)) as u32;
    Some(Win32VirtualDesktopBounds {
        origin_x: min_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        origin_y: min_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        width,
        height,
    })
}

/// Maps absolute pointer coordinates `(x, y)` for `monitor_id` inside `layout` into Win32
/// virtual-desktop `0..=65535` coordinates for `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
///
/// - When `(0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)`, `(x, y)` are treated as
///   normalized ratios on the target monitor (or on the virtual desktop when no monitor list is
///   installed).
/// - Otherwise, `(x, y)` are treated as pixel-space coordinates against `frame_width` x
///   `frame_height` on the target monitor (or direct virtual-desktop coordinates when no monitor
///   list is installed).
pub fn map_win32_output_pointer_to_virtual_desktop(
    x: f64,
    y: f64,
    monitor_id: u32,
    layout: &Win32OutputLayout,
    frame_width: u32,
    frame_height: u32,
) -> (i32, i32) {
    let target = layout
        .monitors
        .iter()
        .find(|m| m.monitor_id == monitor_id && m.width > 0 && m.height > 0)
        .or_else(|| {
            layout
                .monitors
                .iter()
                .find(|m| m.monitor_id == layout.active_monitor_id && m.width > 0 && m.height > 0)
        })
        .or_else(|| {
            layout
                .monitors
                .iter()
                .find(|m| m.is_primary && m.width > 0 && m.height > 0)
        })
        .or_else(|| layout.monitors.iter().find(|m| m.width > 0 && m.height > 0));

    let bounds = layout
        .virtual_desktop
        .or_else(|| compute_win32_virtual_desktop_bounds(&layout.monitors))
        .unwrap_or(Win32VirtualDesktopBounds {
            origin_x: 0,
            origin_y: 0,
            width: frame_width.max(1),
            height: frame_height.max(1),
        });

    let is_normalized = (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y);

    if let Some(monitor) = target {
        let (ratio_x, ratio_y) = if is_normalized {
            (x, y)
        } else {
            let max_fw = f64::from(frame_width.saturating_sub(1).max(1));
            let max_fh = f64::from(frame_height.saturating_sub(1).max(1));
            let rx = if x.is_finite() {
                (x / max_fw).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let ry = if y.is_finite() {
                (y / max_fh).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (rx, ry)
        };

        let global_x = f64::from(monitor.x) + ratio_x * f64::from(monitor.width.saturating_sub(1));
        let global_y = f64::from(monitor.y) + ratio_y * f64::from(monitor.height.saturating_sub(1));
        normalize_win32_virtual_desktop_coords(
            global_x,
            global_y,
            bounds.origin_x,
            bounds.origin_y,
            bounds.width,
            bounds.height,
        )
    } else if is_normalized {
        let global_x = f64::from(bounds.origin_x) + x * f64::from(bounds.width.saturating_sub(1));
        let global_y = f64::from(bounds.origin_y) + y * f64::from(bounds.height.saturating_sub(1));
        normalize_win32_virtual_desktop_coords(
            global_x,
            global_y,
            bounds.origin_x,
            bounds.origin_y,
            bounds.width,
            bounds.height,
        )
    } else {
        normalize_win32_virtual_desktop_coords(
            x,
            y,
            bounds.origin_x,
            bounds.origin_y,
            bounds.width,
            bounds.height,
        )
    }
}

fn map_evdev_scancode_only(scancode: u32) -> Option<Win32KeyMapping> {
    let (virtual_key, scan_code, is_extended) = match scancode {
        // Non-extended keys (Linux evdev 1..=88 match IBM PC XT Set-1 scancodes).
        1 => (0x1B, 0x01, false),  // Escape -> VK_ESCAPE
        2 => (0x31, 0x02, false),  // Digit1 -> '1'
        3 => (0x32, 0x03, false),  // Digit2 -> '2'
        4 => (0x33, 0x04, false),  // Digit3 -> '3'
        5 => (0x34, 0x05, false),  // Digit4 -> '4'
        6 => (0x35, 0x06, false),  // Digit5 -> '5'
        7 => (0x36, 0x07, false),  // Digit6 -> '6'
        8 => (0x37, 0x08, false),  // Digit7 -> '7'
        9 => (0x38, 0x09, false),  // Digit8 -> '8'
        10 => (0x39, 0x0A, false), // Digit9 -> '9'
        11 => (0x30, 0x0B, false), // Digit0 -> '0'
        12 => (0xBD, 0x0C, false), // Minus -> VK_OEM_MINUS
        13 => (0xBB, 0x0D, false), // Equal -> VK_OEM_PLUS
        14 => (0x08, 0x0E, false), // Backspace -> VK_BACK
        15 => (0x09, 0x0F, false), // Tab -> VK_TAB
        16 => (0x51, 0x10, false), // KeyQ -> 'Q'
        17 => (0x57, 0x11, false), // KeyW -> 'W'
        18 => (0x45, 0x12, false), // KeyE -> 'E'
        19 => (0x52, 0x13, false), // KeyR -> 'R'
        20 => (0x54, 0x14, false), // KeyT -> 'T'
        21 => (0x59, 0x15, false), // KeyY -> 'Y'
        22 => (0x55, 0x16, false), // KeyU -> 'U'
        23 => (0x49, 0x17, false), // KeyI -> 'I'
        24 => (0x4F, 0x18, false), // KeyO -> 'O'
        25 => (0x50, 0x19, false), // KeyP -> 'P'
        26 => (0xDB, 0x1A, false), // BracketLeft -> VK_OEM_4
        27 => (0xDD, 0x1B, false), // BracketRight -> VK_OEM_6
        28 => (0x0D, 0x1C, false), // Enter -> VK_RETURN
        29 => (0xA2, 0x1D, false), // ControlLeft -> VK_LCONTROL
        30 => (0x41, 0x1E, false), // KeyA -> 'A'
        31 => (0x53, 0x1F, false), // KeyS -> 'S'
        32 => (0x44, 0x20, false), // KeyD -> 'D'
        33 => (0x46, 0x21, false), // KeyF -> 'F'
        34 => (0x47, 0x22, false), // KeyG -> 'G'
        35 => (0x48, 0x23, false), // KeyH -> 'H'
        36 => (0x4A, 0x24, false), // KeyJ -> 'J'
        37 => (0x4B, 0x25, false), // KeyK -> 'K'
        38 => (0x4C, 0x26, false), // KeyL -> 'L'
        39 => (0xBA, 0x27, false), // Semicolon -> VK_OEM_1
        40 => (0xDE, 0x28, false), // Quote -> VK_OEM_7
        41 => (0xC0, 0x29, false), // Backquote -> VK_OEM_3
        42 => (0xA0, 0x2A, false), // ShiftLeft -> VK_LSHIFT
        43 => (0xDC, 0x2B, false), // Backslash -> VK_OEM_5
        44 => (0x5A, 0x2C, false), // KeyZ -> 'Z'
        45 => (0x58, 0x2D, false), // KeyX -> 'X'
        46 => (0x43, 0x2E, false), // KeyC -> 'C'
        47 => (0x56, 0x2F, false), // KeyV -> 'V'
        48 => (0x42, 0x30, false), // KeyB -> 'B'
        49 => (0x4E, 0x31, false), // KeyN -> 'N'
        50 => (0x4D, 0x32, false), // KeyM -> 'M'
        51 => (0xBC, 0x33, false), // Comma -> VK_OEM_COMMA
        52 => (0xBE, 0x34, false), // Period -> VK_OEM_PERIOD
        53 => (0xBF, 0x35, false), // Slash -> VK_OEM_2
        54 => (0xA1, 0x36, false), // ShiftRight -> VK_RSHIFT
        55 => (0x6A, 0x37, false), // KpMultiply -> VK_MULTIPLY
        56 => (0xA4, 0x38, false), // AltLeft -> VK_LMENU
        57 => (0x20, 0x39, false), // Space -> VK_SPACE
        58 => (0x14, 0x3A, false), // CapsLock -> VK_CAPITAL
        59 => (0x70, 0x3B, false), // F1 -> VK_F1
        60 => (0x71, 0x3C, false), // F2 -> VK_F2
        61 => (0x72, 0x3D, false), // F3 -> VK_F3
        62 => (0x73, 0x3E, false), // F4 -> VK_F4
        63 => (0x74, 0x3F, false), // F5 -> VK_F5
        64 => (0x75, 0x40, false), // F6 -> VK_F6
        65 => (0x76, 0x41, false), // F7 -> VK_F7
        66 => (0x77, 0x42, false), // F8 -> VK_F8
        67 => (0x78, 0x43, false), // F9 -> VK_F9
        68 => (0x79, 0x44, false), // F10 -> VK_F10
        69 => (0x90, 0x45, false), // NumLock -> VK_NUMLOCK
        70 => (0x91, 0x46, false), // ScrollLock -> VK_SCROLL
        71 => (0x67, 0x47, false), // Kp7 -> VK_NUMPAD7
        72 => (0x68, 0x48, false), // Kp8 -> VK_NUMPAD8
        73 => (0x69, 0x49, false), // Kp9 -> VK_NUMPAD9
        74 => (0x6D, 0x4A, false), // KpMinus -> VK_SUBTRACT
        75 => (0x64, 0x4B, false), // Kp4 -> VK_NUMPAD4
        76 => (0x65, 0x4C, false), // Kp5 -> VK_NUMPAD5
        77 => (0x66, 0x4D, false), // Kp6 -> VK_NUMPAD6
        78 => (0x6B, 0x4E, false), // KpPlus -> VK_ADD
        79 => (0x61, 0x4F, false), // Kp1 -> VK_NUMPAD1
        80 => (0x62, 0x50, false), // Kp2 -> VK_NUMPAD2
        81 => (0x63, 0x51, false), // Kp3 -> VK_NUMPAD3
        82 => (0x60, 0x52, false), // Kp0 -> VK_NUMPAD0
        83 => (0x6E, 0x53, false), // KpDot -> VK_DECIMAL
        86 => (0xE2, 0x56, false), // IntlBackslash (ISO 102nd) -> VK_OEM_102
        87 => (0x7A, 0x57, false), // F11 -> VK_F11
        88 => (0x7B, 0x58, false), // F12 -> VK_F12
        // Extended E0-prefixed keys (`KEYEVENTF_EXTENDEDKEY`).
        96 => (0x0D, 0x1C, true),   // KpEnter -> VK_RETURN (ext)
        97 => (0xA3, 0x1D, true),   // ControlRight -> VK_RCONTROL (ext)
        98 => (0x6F, 0x35, true),   // KpDivide -> VK_DIVIDE (ext)
        99 => (0x2C, 0x37, true),   // PrintScreen -> VK_SNAPSHOT (ext)
        100 => (0xA5, 0x38, true),  // AltRight -> VK_RMENU (ext)
        102 => (0x24, 0x47, true),  // Home -> VK_HOME (ext)
        103 => (0x26, 0x48, true),  // ArrowUp -> VK_UP (ext)
        104 => (0x21, 0x49, true),  // PageUp -> VK_PRIOR (ext)
        105 => (0x25, 0x4B, true),  // ArrowLeft -> VK_LEFT (ext)
        106 => (0x27, 0x4D, true),  // ArrowRight -> VK_RIGHT (ext)
        107 => (0x23, 0x4F, true),  // End -> VK_END (ext)
        108 => (0x28, 0x50, true),  // ArrowDown -> VK_DOWN (ext)
        109 => (0x22, 0x51, true),  // PageDown -> VK_NEXT (ext)
        110 => (0x2D, 0x52, true),  // Insert -> VK_INSERT (ext)
        111 => (0x2E, 0x53, true),  // Delete -> VK_DELETE (ext)
        119 => (0x13, 0x45, false), // Pause -> VK_PAUSE
        125 => (0x5B, 0x5B, true),  // SuperLeft -> VK_LWIN (ext)
        126 => (0x5C, 0x5C, true),  // SuperRight -> VK_RWIN (ext)
        127 => (0x5D, 0x5D, true),  // Menu -> VK_APPS (ext)
        _ => return None,
    };

    Some(Win32KeyMapping {
        virtual_key,
        scan_code,
        is_extended,
    })
}

fn map_keysym_to_win32_key(key_code: u32) -> Option<Win32KeyMapping> {
    let evdev_scancode = match key_code {
        // ASCII letters (case-insensitive -> US-104 physical key)
        0x61 | 0x41 => 30, // a/A
        0x62 | 0x42 => 48, // b/B
        0x63 | 0x43 => 46, // c/C
        0x64 | 0x44 => 32, // d/D
        0x65 | 0x45 => 18, // e/E
        0x66 | 0x46 => 33, // f/F
        0x67 | 0x47 => 34, // g/G
        0x68 | 0x48 => 35, // h/H
        0x69 | 0x49 => 23, // i/I
        0x6A | 0x4A => 36, // j/J
        0x6B | 0x4B => 37, // k/K
        0x6C | 0x4C => 38, // l/L
        0x6D | 0x4D => 50, // m/M
        0x6E | 0x4E => 49, // n/N
        0x6F | 0x4F => 24, // o/O
        0x70 | 0x50 => 25, // p/P
        0x71 | 0x51 => 16, // q/Q
        0x72 | 0x52 => 19, // r/R
        0x73 | 0x53 => 31, // s/S
        0x74 | 0x54 => 20, // t/T
        0x75 | 0x55 => 22, // u/U
        0x76 | 0x56 => 47, // v/V
        0x77 | 0x57 => 17, // w/W
        0x78 | 0x58 => 45, // x/X
        0x79 | 0x59 => 21, // y/Y
        0x7A | 0x5A => 44, // z/Z
        // ASCII digits
        0x31 => 2,  // '1'
        0x32 => 3,  // '2'
        0x33 => 4,  // '3'
        0x34 => 5,  // '4'
        0x35 => 6,  // '5'
        0x36 => 7,  // '6'
        0x37 => 8,  // '7'
        0x38 => 9,  // '8'
        0x39 => 10, // '9'
        0x30 => 11, // '0'
        // ASCII whitespace / control / punctuation
        0x1B | 0xFF1B => 1, // Escape
        0x20 => 57,         // Space
        0x2D => 12,         // '-'
        0x3D => 13,         // '='
        0x5B => 26,         // '['
        0x5D => 27,         // ']'
        0x3B => 39,         // ';'
        0x27 => 40,         // '\''
        0x60 => 41,         // '`'
        0x5C => 43,         // '\\'
        0x2C => 51,         // ','
        0x2E => 52,         // '.'
        0x2F => 53,         // '/'
        // X11 named keysyms (matching `perigee-client/src/window.rs`)
        0xFF08 => 14,  // Backspace
        0xFF09 => 15,  // Tab
        0xFF0D => 28,  // Enter
        0xFFFF => 111, // Delete
        0xFF63 => 110, // Insert
        0xFF50 => 102, // Home
        0xFF57 => 107, // End
        0xFF55 => 104, // PageUp
        0xFF56 => 109, // PageDown
        0xFF51 => 105, // ArrowLeft
        0xFF52 => 103, // ArrowUp
        0xFF53 => 106, // ArrowRight
        0xFF54 => 108, // ArrowDown
        0xFFBE => 59,  // F1
        0xFFBF => 60,  // F2
        0xFFC0 => 61,  // F3
        0xFFC1 => 62,  // F4
        0xFFC2 => 63,  // F5
        0xFFC3 => 64,  // F6
        0xFFC4 => 65,  // F7
        0xFFC5 => 66,  // F8
        0xFFC6 => 67,  // F9
        0xFFC7 => 68,  // F10
        0xFFC8 => 87,  // F11
        0xFFC9 => 88,  // F12
        0xFFE5 => 58,  // CapsLock
        0xFFE1 => 42,  // ShiftLeft
        0xFFE2 => 54,  // ShiftRight
        0xFFE3 => 29,  // ControlLeft
        0xFFE4 => 97,  // ControlRight
        0xFFE9 => 56,  // AltLeft
        0xFFEA => 100, // AltRight
        0xFFEB => 125, // SuperLeft
        0xFFEC => 126, // SuperRight
        0xFF61 => 99,  // PrintScreen
        0xFF67 => 127, // Menu
        _ => return None,
    };
    map_evdev_scancode_only(evdev_scancode)
}

/// Translates a Linux `evdev` scancode (and optional logical ASCII/X11 `key_code` fallback when
/// `scancode == 0` or unmapped) into a validated [`Win32KeyMapping`] with true Win32 Set-1
/// scancode, virtual-key code, and `KEYEVENTF_EXTENDEDKEY` flag.
///
/// Returns `None` for unmappable keys rather than casting raw ASCII or X11 keysyms into invalid
/// Win32 virtual-key codes.
pub fn map_evdev_to_win32_key(key_code: u32, scancode: u32) -> Option<Win32KeyMapping> {
    if scancode != 0
        && let Some(mapped) = map_evdev_scancode_only(scancode)
    {
        return Some(mapped);
    }
    map_keysym_to_win32_key(key_code)
}

/// Maps a wire `(key_code, scancode)` pair into `(virtual_key, scan_code, is_extended)` for Win32 `KEYBDINPUT`.
///
/// Delegates to [`map_evdev_to_win32_key`] and returns `(0, 0, false)` for unmapped keys.
pub fn map_scancode_to_win32_vk(key_code: u32, scancode: u32) -> (u16, u16, bool) {
    match map_evdev_to_win32_key(key_code, scancode) {
        Some(mapping) => (mapping.virtual_key, mapping.scan_code, mapping.is_extended),
        None => (0, 0, false),
    }
}

/// Encodes active [`KeyModifiers`] into modifier key-down or key-up [`TranslatedWin32Input`] packets
/// using real Win32 Set-1 scancodes and `WIN32_KEYEVENTF_SCANCODE`.
pub fn encode_win32_modifier_transitions(
    modifiers: KeyModifiers,
    key_up: bool,
) -> Vec<TranslatedWin32Input> {
    let mut out = Vec::new();
    let base_flags = WIN32_KEYEVENTF_SCANCODE | if key_up { WIN32_KEYEVENTF_KEYUP } else { 0 };

    if modifiers.shift {
        out.push(TranslatedWin32Input::Keyboard {
            virtual_key: VK_SHIFT_CODE,
            scan_code: 0x2A,
            flags: base_flags,
        });
    }
    if modifiers.ctrl {
        out.push(TranslatedWin32Input::Keyboard {
            virtual_key: VK_CONTROL_CODE,
            scan_code: 0x1D,
            flags: base_flags,
        });
    }
    if modifiers.alt {
        out.push(TranslatedWin32Input::Keyboard {
            virtual_key: VK_MENU_CODE,
            scan_code: 0x38,
            flags: base_flags,
        });
    }
    if modifiers.logo {
        out.push(TranslatedWin32Input::Keyboard {
            virtual_key: VK_LWIN_CODE,
            scan_code: 0x5B,
            flags: base_flags | WIN32_KEYEVENTF_EXTENDEDKEY,
        });
    }

    out
}

/// Translates a wire [`InputEvent`] into a sequence of validated [`TranslatedWin32Input`] structs
/// using the active multi-monitor [`Win32OutputLayout`] and encoded frame dimensions.
pub fn translate_input_event_to_win32_in_layout(
    event: &InputEvent,
    layout: &Win32OutputLayout,
    screen_width: u32,
    screen_height: u32,
) -> Result<Vec<TranslatedWin32Input>> {
    match event {
        InputEvent::MouseMove {
            monitor_id,
            x,
            y,
            is_absolute,
        } => {
            if *is_absolute {
                let (dx, dy) = map_win32_output_pointer_to_virtual_desktop(
                    *x,
                    *y,
                    *monitor_id,
                    layout,
                    screen_width,
                    screen_height,
                );
                Ok(vec![TranslatedWin32Input::Mouse {
                    dx,
                    dy,
                    mouse_data: 0,
                    flags: WIN32_MOUSEEVENTF_MOVE
                        | WIN32_MOUSEEVENTF_ABSOLUTE
                        | WIN32_MOUSEEVENTF_VIRTUALDESK,
                }])
            } else {
                let dx = if x.is_finite() { x.round() as i32 } else { 0 };
                let dy = if y.is_finite() { y.round() as i32 } else { 0 };
                Ok(vec![TranslatedWin32Input::Mouse {
                    dx,
                    dy,
                    mouse_data: 0,
                    flags: WIN32_MOUSEEVENTF_MOVE,
                }])
            }
        }
        InputEvent::MouseButton {
            button,
            state,
            x,
            y,
        } => {
            let (dx, dy) = map_win32_output_pointer_to_virtual_desktop(
                *x,
                *y,
                layout.active_monitor_id,
                layout,
                screen_width,
                screen_height,
            );
            let is_pressed = *state == ElementState::Pressed;

            let (btn_flag, mouse_data) = match button {
                MouseButtonCode::Left => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_LEFTDOWN
                    } else {
                        WIN32_MOUSEEVENTF_LEFTUP
                    },
                    0,
                ),
                MouseButtonCode::Right => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_RIGHTDOWN
                    } else {
                        WIN32_MOUSEEVENTF_RIGHTUP
                    },
                    0,
                ),
                MouseButtonCode::Middle => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_MIDDLEDOWN
                    } else {
                        WIN32_MOUSEEVENTF_MIDDLEUP
                    },
                    0,
                ),
                MouseButtonCode::Back => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_XDOWN
                    } else {
                        WIN32_MOUSEEVENTF_XUP
                    },
                    WIN32_XBUTTON1,
                ),
                MouseButtonCode::Forward => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_XDOWN
                    } else {
                        WIN32_MOUSEEVENTF_XUP
                    },
                    WIN32_XBUTTON2,
                ),
                MouseButtonCode::Other(code) => (
                    if is_pressed {
                        WIN32_MOUSEEVENTF_XDOWN
                    } else {
                        WIN32_MOUSEEVENTF_XUP
                    },
                    if u32::from(*code) == WIN32_XBUTTON2 {
                        WIN32_XBUTTON2
                    } else {
                        WIN32_XBUTTON1
                    },
                ),
            };

            Ok(vec![TranslatedWin32Input::Mouse {
                dx,
                dy,
                mouse_data,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK
                    | btn_flag,
            }])
        }
        InputEvent::MouseWheel {
            delta_x,
            delta_y,
            unit,
        } => {
            let scale = match unit {
                WheelUnit::Line => f32::from(WIN32_WHEEL_DELTA as i16),
                WheelUnit::Pixel => 1.0,
            };
            let mut inputs = Vec::new();
            let scaled_y = if delta_y.is_finite() {
                (*delta_y * scale).round() as i32
            } else {
                0
            };
            let scaled_x = if delta_x.is_finite() {
                (*delta_x * scale).round() as i32
            } else {
                0
            };

            if scaled_y != 0 {
                inputs.push(TranslatedWin32Input::Mouse {
                    dx: 0,
                    dy: 0,
                    mouse_data: scaled_y as u32,
                    flags: WIN32_MOUSEEVENTF_WHEEL,
                });
            }
            if scaled_x != 0 {
                inputs.push(TranslatedWin32Input::Mouse {
                    dx: 0,
                    dy: 0,
                    mouse_data: scaled_x as u32,
                    flags: WIN32_MOUSEEVENTF_HWHEEL,
                });
            }
            if inputs.is_empty() {
                inputs.push(TranslatedWin32Input::Mouse {
                    dx: 0,
                    dy: 0,
                    mouse_data: 0,
                    flags: WIN32_MOUSEEVENTF_WHEEL,
                });
            }
            Ok(inputs)
        }
        InputEvent::KeyEvent {
            key_code,
            scancode,
            state,
            ..
        } => {
            let Some(mapping) = map_evdev_to_win32_key(*key_code, *scancode) else {
                return Ok(Vec::new());
            };
            let is_released = *state == ElementState::Released;

            let mut flags = if mapping.scan_code != 0 {
                WIN32_KEYEVENTF_SCANCODE
            } else {
                0
            };
            if mapping.is_extended {
                flags |= WIN32_KEYEVENTF_EXTENDEDKEY;
            }
            if is_released {
                flags |= WIN32_KEYEVENTF_KEYUP;
            }

            Ok(vec![TranslatedWin32Input::Keyboard {
                virtual_key: mapping.virtual_key,
                scan_code: mapping.scan_code,
                flags,
            }])
        }
        InputEvent::TouchEvent { phase, x, y, .. } => {
            let (dx, dy) = map_win32_output_pointer_to_virtual_desktop(
                *x,
                *y,
                layout.active_monitor_id,
                layout,
                screen_width,
                screen_height,
            );
            let phase_flag = match phase {
                TouchPhase::Started => WIN32_MOUSEEVENTF_LEFTDOWN,
                TouchPhase::Moved => 0,
                TouchPhase::Ended | TouchPhase::Cancelled => WIN32_MOUSEEVENTF_LEFTUP,
            };
            Ok(vec![TranslatedWin32Input::Mouse {
                dx,
                dy,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK
                    | phase_flag,
            }])
        }
        InputEvent::TextInput { text } => {
            let mut sequence = Vec::with_capacity(text.len() * 2);
            for unit in text.encode_utf16() {
                sequence.push(TranslatedWin32Input::Keyboard {
                    virtual_key: 0,
                    scan_code: unit,
                    flags: WIN32_KEYEVENTF_UNICODE,
                });
                sequence.push(TranslatedWin32Input::Keyboard {
                    virtual_key: 0,
                    scan_code: unit,
                    flags: WIN32_KEYEVENTF_UNICODE | WIN32_KEYEVENTF_KEYUP,
                });
            }
            Ok(sequence)
        }
    }
}

/// Translates a wire [`InputEvent`] into a sequence of validated [`TranslatedWin32Input`] structs
/// bounded to `screen_width` x `screen_height` using a default single-screen layout.
pub fn translate_input_event_to_win32(
    event: &InputEvent,
    screen_width: u32,
    screen_height: u32,
) -> Result<Vec<TranslatedWin32Input>> {
    translate_input_event_to_win32_in_layout(
        event,
        &Win32OutputLayout::default(),
        screen_width,
        screen_height,
    )
}

/// Windows Win32 `SendInput` Native Input Injector (`INPUT_MOUSE` / `INPUT_KEYBOARD`).
pub struct WindowsSendInputInjector {
    screen_width: AtomicU32,
    screen_height: AtomicU32,
    output_layout: Mutex<Win32OutputLayout>,
    live_injection_enabled: bool,
    injected_count: AtomicU64,
}

impl WindowsSendInputInjector {
    /// Creates a new [`WindowsSendInputInjector`] for a display of `screen_width` x `screen_height`.
    /// By default, live OS `SendInput` execution is disabled during unit tests unless explicitly enabled.
    pub fn new(screen_width: u32, screen_height: u32) -> Self {
        Self {
            screen_width: AtomicU32::new(screen_width.max(1)),
            screen_height: AtomicU32::new(screen_height.max(1)),
            output_layout: Mutex::new(Win32OutputLayout::default()),
            live_injection_enabled: false,
            injected_count: AtomicU64::new(0),
        }
    }

    /// Creates a new [`WindowsSendInputInjector`] with live Win32 `SendInput` enabled on Windows.
    pub fn new_live(screen_width: u32, screen_height: u32) -> Self {
        Self {
            screen_width: AtomicU32::new(screen_width.max(1)),
            screen_height: AtomicU32::new(screen_height.max(1)),
            output_layout: Mutex::new(Win32OutputLayout::default()),
            live_injection_enabled: cfg!(target_os = "windows"),
            injected_count: AtomicU64::new(0),
        }
    }

    /// Updates the encoded frame pixel dimensions that pixel-space pointer coordinates are
    /// scaled against, without mutating `output_layout`.
    pub fn set_screen_size(&self, width: u32, height: u32) {
        self.screen_width.store(width.max(1), Ordering::Relaxed);
        self.screen_height.store(height.max(1), Ordering::Relaxed);
    }

    /// Stores the active multi-monitor layout and updates `screen_width`/`screen_height` from
    /// the active monitor when present.
    pub fn set_output_layout(&self, monitors: Vec<MonitorInfo>, active_monitor_id: u32) {
        let mut layout = self
            .output_layout
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let virtual_desktop = compute_win32_virtual_desktop_bounds(&monitors);
        if let Some(active) = monitors
            .iter()
            .find(|m| m.monitor_id == active_monitor_id && m.width > 0 && m.height > 0)
            .or_else(|| {
                monitors
                    .iter()
                    .find(|m| m.is_primary && m.width > 0 && m.height > 0)
            })
            .or_else(|| monitors.iter().find(|m| m.width > 0 && m.height > 0))
        {
            self.screen_width
                .store(active.width.max(1), Ordering::Relaxed);
            self.screen_height
                .store(active.height.max(1), Ordering::Relaxed);
        }
        layout.monitors = monitors;
        layout.active_monitor_id = active_monitor_id;
        layout.virtual_desktop = virtual_desktop;
    }

    /// Returns the active [`Win32VirtualDesktopBounds`], preferring the installed output layout,
    /// falling back to Win32 `GetSystemMetrics(SM_*VIRTUALSCREEN)` on Windows only when live
    /// injection is enabled (`live_injection_enabled`), and finally to the configured
    /// `screen_width` x `screen_height`.
    pub fn virtual_desktop_bounds(&self) -> Win32VirtualDesktopBounds {
        {
            let layout = self
                .output_layout
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(bounds) = layout
                .virtual_desktop
                .or_else(|| compute_win32_virtual_desktop_bounds(&layout.monitors))
            {
                return bounds;
            }
        }

        #[cfg(target_os = "windows")]
        if self.live_injection_enabled {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN,
            };

            // SAFETY: `GetSystemMetrics` is a stateless Win32 display metric query taking valid
            // `SM_*VIRTUALSCREEN` constants with no pointer arguments or aliasing requirements.
            let (origin_x, origin_y, width, height) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            if width > 0 && height > 0 {
                return Win32VirtualDesktopBounds {
                    origin_x,
                    origin_y,
                    width: width as u32,
                    height: height as u32,
                };
            }
        }

        Win32VirtualDesktopBounds {
            origin_x: 0,
            origin_y: 0,
            width: self.screen_width.load(Ordering::Relaxed).max(1),
            height: self.screen_height.load(Ordering::Relaxed).max(1),
        }
    }

    /// Returns the total number of Win32 `INPUT` packets translated and processed by this injector.
    pub fn injected_count(&self) -> u64 {
        self.injected_count.load(Ordering::SeqCst)
    }

    #[cfg(target_os = "windows")]
    fn dispatch_win32_send_input(&self, translated: &[TranslatedWin32Input]) -> Result<()> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            MOUSE_EVENT_FLAGS, MOUSEINPUT, SendInput, VIRTUAL_KEY,
        };

        if translated.is_empty() {
            return Ok(());
        }

        let mut raw_inputs = Vec::with_capacity(translated.len());
        for item in translated {
            match item {
                TranslatedWin32Input::Mouse {
                    dx,
                    dy,
                    mouse_data,
                    flags,
                } => {
                    raw_inputs.push(INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: *dx,
                                dy: *dy,
                                mouseData: *mouse_data,
                                dwFlags: MOUSE_EVENT_FLAGS(*flags),
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
                TranslatedWin32Input::Keyboard {
                    virtual_key,
                    scan_code,
                    flags,
                } => {
                    raw_inputs.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VIRTUAL_KEY(*virtual_key),
                                wScan: *scan_code,
                                dwFlags: KEYBD_EVENT_FLAGS(*flags),
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
            }
        }

        let cb_size = core::mem::size_of::<INPUT>() as i32;
        // SAFETY: `raw_inputs` is a contiguous slice of properly initialized Win32 `INPUT`
        // structures (`INPUT_MOUSE` and `INPUT_KEYBOARD` union variants matched to `r#type`),
        // and `cb_size` is the exact byte size of `INPUT` (`core::mem::size_of::<INPUT>()`).
        // `SendInput` synchronously copies the array into the kernel input stream before returning.
        let inserted = unsafe { SendInput(&raw_inputs, cb_size) };
        if inserted == 0 {
            bail!(
                "Win32 SendInput failed to inject any events (0 of {} inserted; possible UIPI or secure desktop block)",
                raw_inputs.len()
            );
        }
        debug!(
            requested = raw_inputs.len(),
            inserted, "Dispatched Win32 SendInput event batch"
        );

        Ok(())
    }
}

impl Default for WindowsSendInputInjector {
    fn default() -> Self {
        Self::new(2560, 1440)
    }
}

impl HostInputInjector for WindowsSendInputInjector {
    fn inject_input(&self, event: &InputEvent) -> Result<()> {
        let mut layout = {
            self.output_layout
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        if layout.virtual_desktop.is_none() {
            layout.virtual_desktop = Some(self.virtual_desktop_bounds());
        }
        let width = self.screen_width.load(Ordering::Relaxed);
        let height = self.screen_height.load(Ordering::Relaxed);
        let translated = translate_input_event_to_win32_in_layout(event, &layout, width, height)?;
        self.injected_count
            .fetch_add(translated.len() as u64, Ordering::SeqCst);

        #[cfg(target_os = "windows")]
        if self.live_injection_enabled {
            self.dispatch_win32_send_input(&translated)?;
        }

        debug!(
            count = translated.len(),
            live = self.live_injection_enabled,
            "Windows SendInput event batch processed"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dxgi_format_mapping_and_surface_validation() {
        assert_eq!(
            map_dxgi_format_to_wire(DXGI_FORMAT_B8G8R8A8_UNORM_RAW),
            Some(PixelFormat::Bgra8)
        );
        assert_eq!(
            map_dxgi_format_to_wire(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_RAW),
            Some(PixelFormat::Bgra8)
        );
        assert_eq!(
            map_dxgi_format_to_wire(DXGI_FORMAT_R8G8B8A8_UNORM_RAW),
            Some(PixelFormat::Rgba8)
        );
        assert_eq!(
            map_dxgi_format_to_wire(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB_RAW),
            Some(PixelFormat::Rgba8)
        );
        assert_eq!(
            map_dxgi_format_to_wire(DXGI_FORMAT_NV12_RAW),
            Some(PixelFormat::NV12)
        );
        assert_eq!(map_dxgi_format_to_wire(0), None);

        let bgra = WindowsDxgiSurfaceDescriptor::new_bgra8(0, 2560, 1440).unwrap();
        assert_eq!(bgra.output_index, 0);
        assert_eq!(bgra.pixel_format, PixelFormat::Bgra8);
        assert!(bgra.is_shared_nt_handle);
        assert_eq!(bgra.subresources.len(), 1);
        assert_eq!(bgra.subresources[0].row_pitch, 2560 * 4);
        assert_eq!(bgra.subresources[0].depth_pitch, 2560 * 4 * 1440);

        let rgba = WindowsDxgiSurfaceDescriptor::new_rgba8(1, 1920, 1080).unwrap();
        assert_eq!(rgba.pixel_format, PixelFormat::Rgba8);
        assert_eq!(rgba.subresources[0].row_pitch, 1920 * 4);

        let nv12 = WindowsDxgiSurfaceDescriptor::new_nv12(0, 1920, 1080).unwrap();
        assert_eq!(nv12.pixel_format, PixelFormat::NV12);
        assert_eq!(nv12.subresources.len(), 2);
        assert_eq!(nv12.subresources[0].row_pitch, 1920);
        assert_eq!(nv12.subresources[1].row_pitch, 1920);

        // Zero dimensions should fail
        assert!(WindowsDxgiSurfaceDescriptor::new_bgra8(0, 0, 1080).is_err());
        assert!(WindowsDxgiSurfaceDescriptor::new_bgra8(0, 1920, 0).is_err());

        // Under-sized row_pitch should fail
        let bad_pitch = WindowsDxgiSurfaceDescriptor::new(
            0,
            1920,
            1080,
            DXGI_FORMAT_B8G8R8A8_UNORM_RAW,
            true,
            false,
            vec![DxgiSubresourceLayout {
                subresource_index: 0,
                width: 1920,
                height: 1080,
                row_pitch: 1024,
                depth_pitch: 1024 * 1080,
                offset: 0,
            }],
        );
        assert!(bad_pitch.is_err());

        // Single-plane NV12 should fail
        let bad_nv12 = WindowsDxgiSurfaceDescriptor::new(
            0,
            1920,
            1080,
            DXGI_FORMAT_NV12_RAW,
            true,
            false,
            vec![DxgiSubresourceLayout {
                subresource_index: 0,
                width: 1920,
                height: 1080,
                row_pitch: 1920,
                depth_pitch: 1920 * 1080,
                offset: 0,
            }],
        );
        assert!(bad_nv12.is_err());

        // NV12 with under-sized UV chroma row_pitch or overlapping offset should fail
        let bad_nv12_uv_pitch = WindowsDxgiSurfaceDescriptor::new(
            0,
            1920,
            1080,
            DXGI_FORMAT_NV12_RAW,
            true,
            false,
            vec![
                DxgiSubresourceLayout {
                    subresource_index: 0,
                    width: 1920,
                    height: 1080,
                    row_pitch: 1920,
                    depth_pitch: 1920 * 1080,
                    offset: 0,
                },
                DxgiSubresourceLayout {
                    subresource_index: 1,
                    width: 960,
                    height: 540,
                    row_pitch: 960, // too small: UV interleaved requires >= 1920
                    depth_pitch: 960 * 540,
                    offset: 1920 * 1080,
                },
            ],
        );
        assert!(bad_nv12_uv_pitch.is_err());

        let bad_nv12_uv_offset = WindowsDxgiSurfaceDescriptor::new(
            0,
            1920,
            1080,
            DXGI_FORMAT_NV12_RAW,
            true,
            false,
            vec![
                DxgiSubresourceLayout {
                    subresource_index: 0,
                    width: 1920,
                    height: 1080,
                    row_pitch: 1920,
                    depth_pitch: 1920 * 1080,
                    offset: 0,
                },
                DxgiSubresourceLayout {
                    subresource_index: 1,
                    width: 960,
                    height: 540,
                    row_pitch: 1920,
                    depth_pitch: 1920 * 540,
                    offset: 1024, // overlaps Y luma plane!
                },
            ],
        );
        assert!(bad_nv12_uv_offset.is_err());
    }

    #[test]
    fn test_windows_dxgi_capturer_headless_fallback() {
        assert!(WindowsDxgiCapturer::new(1, 0, 1440).is_err());

        let mut capturer = WindowsDxgiCapturer::new(1, 2560, 1440).unwrap();
        assert_eq!(capturer.backend_type(), CaptureBackendType::WindowsDxgi);
        assert_eq!(
            capturer.dxgi_interfaces(),
            ("IDXGIOutputDuplication", "ID3D11Texture2D")
        );

        let monitors = capturer.enumerate_monitors().unwrap();
        assert_eq!(monitors.len(), 1);
        assert_eq!(monitors[0].monitor_id, 1);
        assert!(monitors[0].width >= 1);
        assert!(monitors[0].height >= 1);
        assert!(monitors[0].is_primary);

        let f1 = capturer.capture_next_frame().unwrap();
        assert_eq!(f1.frame_index, 1);
        assert_eq!(f1.pixel_format, PixelFormat::Bgra8);
        assert!(f1.is_dmabuf_or_metal_handle);

        let f2 = capturer.capture_next_frame().unwrap();
        assert_eq!(f2.frame_index, 2);
    }

    #[test]
    fn test_copy_dxgi_staging_rows_strips_row_pitch_padding_and_validates_bounds() {
        // 2x2 BGRA image (row_bytes = 8) with row_pitch = 16 (8 bytes padding per row).
        let src: Vec<u8> = vec![
            1, 2, 3, 4, 5, 6, 7, 8, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, // row 0
            9, 10, 11, 12, 13, 14, 15, 16, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB,
            0xBB, // row 1
        ];
        let packed = copy_dxgi_staging_rows(&src, 16, 2, 2, 4).unwrap();
        assert_eq!(
            packed,
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );

        // Zero dimensions or zero bpp must fail.
        assert!(copy_dxgi_staging_rows(&src, 16, 0, 2, 4).is_err());
        assert!(copy_dxgi_staging_rows(&src, 16, 2, 0, 4).is_err());
        assert!(copy_dxgi_staging_rows(&src, 16, 2, 2, 0).is_err());

        // Undersized row_pitch (< width * bpp) must fail.
        assert!(copy_dxgi_staging_rows(&src, 4, 2, 2, 4).is_err());

        // Truncated source buffer (< row_pitch * (height - 1) + row_bytes) must fail.
        assert!(copy_dxgi_staging_rows(&src[..20], 16, 2, 2, 4).is_err());
    }

    #[test]
    fn test_classify_dxgi_acquire_hresult_outcomes() {
        assert_eq!(
            classify_dxgi_acquire_hresult(0),
            DxgiAcquireOutcome::FrameReady
        );
        assert_eq!(
            classify_dxgi_acquire_hresult(DXGI_ERROR_WAIT_TIMEOUT_RAW),
            DxgiAcquireOutcome::Timeout
        );
        assert_eq!(
            classify_dxgi_acquire_hresult(DXGI_ERROR_ACCESS_LOST_RAW),
            DxgiAcquireOutcome::AccessLost
        );
        assert_eq!(
            classify_dxgi_acquire_hresult(DXGI_ERROR_DEVICE_REMOVED_RAW),
            DxgiAcquireOutcome::AccessLost
        );
        assert_eq!(
            classify_dxgi_acquire_hresult(DXGI_ERROR_DEVICE_RESET_RAW),
            DxgiAcquireOutcome::AccessLost
        );
        let arbitrary_err = 0x8000_4005_u32 as i32;
        assert_eq!(
            classify_dxgi_acquire_hresult(arbitrary_err),
            DxgiAcquireOutcome::Fatal(arbitrary_err)
        );
    }

    #[test]
    fn test_build_dxgi_monitor_list_and_formatting() {
        assert_eq!(
            format_windows_monitor_list(&[]),
            "no Windows DXGI outputs found"
        );

        let descs = vec![
            DxgiOutputDesc {
                adapter_index: 0,
                output_index: 0,
                name: r"\\.\DISPLAY2".to_string(),
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1080,
                refresh_rate_hz: 144,
                attached_to_desktop: true,
            },
            DxgiOutputDesc {
                adapter_index: 0,
                output_index: 1,
                name: r"\\.\DISPLAY_OFF".to_string(),
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
                refresh_rate_hz: 60,
                attached_to_desktop: false,
            },
            DxgiOutputDesc {
                adapter_index: 1,
                output_index: 0,
                name: r"\\.\DISPLAY1".to_string(),
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1440,
                refresh_rate_hz: 60,
                attached_to_desktop: true,
            },
        ];

        let monitors = build_dxgi_monitor_list(&descs);
        assert_eq!(monitors.len(), 2);

        assert_eq!(monitors[0].monitor_id, 1);
        assert_eq!(monitors[0].name, r"\\.\DISPLAY2");
        assert_eq!(monitors[0].x, -1920);
        assert_eq!(monitors[0].y, 0);
        assert_eq!(monitors[0].width, 1920);
        assert_eq!(monitors[0].height, 1080);
        assert_eq!(monitors[0].refresh_rate_hz, 144);
        assert!(!monitors[0].is_primary);

        assert_eq!(monitors[1].monitor_id, 2);
        assert_eq!(monitors[1].name, r"\\.\DISPLAY1");
        assert_eq!(monitors[1].x, 0);
        assert_eq!(monitors[1].y, 0);
        assert_eq!(monitors[1].width, 2560);
        assert_eq!(monitors[1].height, 1440);
        assert_eq!(monitors[1].refresh_rate_hz, 60);
        assert!(monitors[1].is_primary);

        let formatted = format_windows_monitor_list(&monitors);
        let lines: Vec<&str> = formatted.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], r"0: \\.\DISPLAY2 1920x1080-1920+0 @144Hz");
        assert_eq!(lines[1], r"1: \\.\DISPLAY1 2560x1440+0+0 @60Hz (primary)");

        // Fallback primary when no output sits at (0, 0): index 0 becomes primary.
        let non_origin = build_dxgi_monitor_list(&[DxgiOutputDesc {
            adapter_index: 0,
            output_index: 0,
            name: r"\\.\DISPLAY3".to_string(),
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
            refresh_rate_hz: 600,
            attached_to_desktop: true,
        }]);
        assert_eq!(non_origin.len(), 1);
        assert!(non_origin[0].is_primary);
        assert_eq!(non_origin[0].refresh_rate_hz, 500);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_windows_dxgi_connect_live_fails_closed_off_windows() {
        assert!(WindowsDxgiCapturer::connect_live(0).is_err());
        assert!(enumerate_windows_outputs().is_err());
    }

    #[test]
    fn test_win32_sendinput_translation_and_injection() {
        let injector = WindowsSendInputInjector::new(1920, 1080);
        assert_eq!(injector.injected_count(), 0);

        // 1. Absolute MouseMove normalization to 0..=65535 + clamping of out-of-bounds/NaN
        assert_eq!(
            normalize_win32_absolute_coords(0.0, 0.0, 1920, 1080),
            (0, 0)
        );
        assert_eq!(
            normalize_win32_absolute_coords(1919.0, 1079.0, 1920, 1080),
            (65535, 65535)
        );
        assert_eq!(
            normalize_win32_absolute_coords(-200.0, 5000.0, 1920, 1080),
            (0, 65535)
        );
        assert_eq!(
            normalize_win32_absolute_coords(f64::NAN, f64::INFINITY, 1920, 1080),
            (0, 0)
        );

        // Multi-monitor negative origin virtual desktop normalization:
        // Secondary monitor to the left of primary: origin (-1920, -540), total virtual desktop 3840x2160
        assert_eq!(
            normalize_win32_virtual_desktop_coords(-1920.0, -540.0, -1920, -540, 3840, 2160),
            (0, 0)
        );
        assert_eq!(
            normalize_win32_virtual_desktop_coords(1919.0, 1619.0, -1920, -540, 3840, 2160),
            (65535, 65535)
        );

        let move_ev = InputEvent::MouseMove {
            monitor_id: 1,
            x: 1919.0,
            y: 1079.0,
            is_absolute: true,
        };
        let translated_move = translate_input_event_to_win32(&move_ev, 1920, 1080).unwrap();
        assert_eq!(
            translated_move,
            vec![TranslatedWin32Input::Mouse {
                dx: 65535,
                dy: 65535,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK,
            }]
        );
        injector.inject_input(&move_ev).unwrap();

        // 2. Back XButton press & MouseButtonCode::Other XBUTTON sanitization
        let btn_ev = InputEvent::MouseButton {
            button: MouseButtonCode::Back,
            state: ElementState::Pressed,
            x: 0.0,
            y: 0.0,
        };
        let translated_btn = translate_input_event_to_win32(&btn_ev, 1920, 1080).unwrap();
        assert_eq!(
            translated_btn,
            vec![TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: WIN32_XBUTTON1,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK
                    | WIN32_MOUSEEVENTF_XDOWN,
            }]
        );
        injector.inject_input(&btn_ev).unwrap();

        let other_btn_ev = InputEvent::MouseButton {
            button: MouseButtonCode::Other(99),
            state: ElementState::Released,
            x: 0.0,
            y: 0.0,
        };
        let translated_other_btn =
            translate_input_event_to_win32(&other_btn_ev, 1920, 1080).unwrap();
        assert_eq!(
            translated_other_btn[0],
            TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: WIN32_XBUTTON1,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK
                    | WIN32_MOUSEEVENTF_XUP,
            }
        );

        // 3. MouseWheel line unit scaling by WHEEL_DELTA (120)
        let wheel_ev = InputEvent::MouseWheel {
            delta_x: 1.0,
            delta_y: -2.0,
            unit: WheelUnit::Line,
        };
        let translated_wheel = translate_input_event_to_win32(&wheel_ev, 1920, 1080).unwrap();
        assert_eq!(translated_wheel.len(), 2);
        assert_eq!(
            translated_wheel[0],
            TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: (-240i32) as u32,
                flags: WIN32_MOUSEEVENTF_WHEEL,
            }
        );
        assert_eq!(
            translated_wheel[1],
            TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: 120,
                flags: WIN32_MOUSEEVENTF_HWHEEL,
            }
        );
        injector.inject_input(&wheel_ev).unwrap();

        // 4. KeyEvent with Ctrl+Shift modifiers and extended key handling (Delete -> Set-1 0x53, no
        // premature modifier synthesis) + explicit `encode_win32_modifier_transitions` verification
        let key_ev = InputEvent::KeyEvent {
            key_code: 0,
            scancode: 111, // Delete (extended)
            state: ElementState::Pressed,
            modifiers: KeyModifiers {
                shift: true,
                ctrl: true,
                alt: false,
                logo: false,
            },
        };
        let translated_key = translate_input_event_to_win32(&key_ev, 1920, 1080).unwrap();
        assert_eq!(
            translated_key,
            vec![TranslatedWin32Input::Keyboard {
                virtual_key: 0x2E, // VK_DELETE
                scan_code: 0x53,   // Set-1 Delete
                flags: WIN32_KEYEVENTF_SCANCODE | WIN32_KEYEVENTF_EXTENDEDKEY,
            }]
        );
        injector.inject_input(&key_ev).unwrap();

        let mod_downs = encode_win32_modifier_transitions(
            KeyModifiers {
                shift: true,
                ctrl: true,
                alt: true,
                logo: true,
            },
            false,
        );
        assert_eq!(
            mod_downs,
            vec![
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_SHIFT_CODE,
                    scan_code: 0x2A,
                    flags: WIN32_KEYEVENTF_SCANCODE,
                },
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_CONTROL_CODE,
                    scan_code: 0x1D,
                    flags: WIN32_KEYEVENTF_SCANCODE,
                },
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_MENU_CODE,
                    scan_code: 0x38,
                    flags: WIN32_KEYEVENTF_SCANCODE,
                },
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_LWIN_CODE,
                    scan_code: 0x5B,
                    flags: WIN32_KEYEVENTF_SCANCODE | WIN32_KEYEVENTF_EXTENDEDKEY,
                },
            ]
        );
        let mod_ups = encode_win32_modifier_transitions(
            KeyModifiers {
                shift: true,
                ctrl: false,
                alt: false,
                logo: true,
            },
            true,
        );
        assert_eq!(
            mod_ups,
            vec![
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_SHIFT_CODE,
                    scan_code: 0x2A,
                    flags: WIN32_KEYEVENTF_SCANCODE | WIN32_KEYEVENTF_KEYUP,
                },
                TranslatedWin32Input::Keyboard {
                    virtual_key: VK_LWIN_CODE,
                    scan_code: 0x5B,
                    flags: WIN32_KEYEVENTF_SCANCODE
                        | WIN32_KEYEVENTF_KEYUP
                        | WIN32_KEYEVENTF_EXTENDEDKEY,
                },
            ]
        );

        // 5. Unicode TextInput (down + up per UTF-16 code unit)
        let text_ev = InputEvent::TextInput {
            text: "Win".to_string(),
        };
        let translated_text = translate_input_event_to_win32(&text_ev, 1920, 1080).unwrap();
        assert_eq!(translated_text.len(), 6);
        assert_eq!(
            translated_text[0],
            TranslatedWin32Input::Keyboard {
                virtual_key: 0,
                scan_code: b'W' as u16,
                flags: WIN32_KEYEVENTF_UNICODE,
            }
        );
        assert_eq!(
            translated_text[1],
            TranslatedWin32Input::Keyboard {
                virtual_key: 0,
                scan_code: b'W' as u16,
                flags: WIN32_KEYEVENTF_UNICODE | WIN32_KEYEVENTF_KEYUP,
            }
        );
        injector.inject_input(&text_ev).unwrap();

        assert_eq!(injector.injected_count(), 1 + 1 + 2 + 1 + 6);
    }

    #[test]
    fn test_evdev_to_win32_set1_full_keyboard_and_extended_keys() {
        // Delete & navigation / arrow extended keys
        assert_eq!(
            map_evdev_to_win32_key(0, 111),
            Some(Win32KeyMapping {
                virtual_key: 0x2E,
                scan_code: 0x53,
                is_extended: true,
            })
        );
        let extended_nav = [
            (102, 0x24, 0x47), // Home
            (103, 0x26, 0x48), // ArrowUp
            (104, 0x21, 0x49), // PageUp
            (105, 0x25, 0x4B), // ArrowLeft
            (106, 0x27, 0x4D), // ArrowRight
            (107, 0x23, 0x4F), // End
            (108, 0x28, 0x50), // ArrowDown
            (109, 0x22, 0x51), // PageDown
            (110, 0x2D, 0x52), // Insert
            (111, 0x2E, 0x53), // Delete
        ];
        for (evdev, expected_vk, expected_scan) in extended_nav {
            let mapped = map_evdev_to_win32_key(0, evdev)
                .unwrap_or_else(|| panic!("missing mapping for evdev {evdev}"));
            assert_eq!(
                mapped,
                Win32KeyMapping {
                    virtual_key: expected_vk,
                    scan_code: expected_scan,
                    is_extended: true,
                }
            );
            assert_eq!(
                map_scancode_to_win32_vk(0, evdev),
                (expected_vk, expected_scan, true)
            );
        }

        // Full A..Z coverage (evdev scancodes -> VK 'A'..='Z', Set-1 scan == evdev)
        let letters = [
            (30, b'A'),
            (48, b'B'),
            (46, b'C'),
            (32, b'D'),
            (18, b'E'),
            (33, b'F'),
            (34, b'G'),
            (35, b'H'),
            (23, b'I'),
            (36, b'J'),
            (37, b'K'),
            (38, b'L'),
            (50, b'M'),
            (49, b'N'),
            (24, b'O'),
            (25, b'P'),
            (16, b'Q'),
            (19, b'R'),
            (31, b'S'),
            (20, b'T'),
            (22, b'U'),
            (47, b'V'),
            (17, b'W'),
            (45, b'X'),
            (21, b'Y'),
            (44, b'Z'),
        ];
        for (evdev, ascii_upper) in letters {
            assert_eq!(
                map_evdev_to_win32_key(0, evdev),
                Some(Win32KeyMapping {
                    virtual_key: u16::from(ascii_upper),
                    scan_code: evdev as u16,
                    is_extended: false,
                })
            );
        }

        // Digits 0..9
        let digits = [
            (2, b'1'),
            (3, b'2'),
            (4, b'3'),
            (5, b'4'),
            (6, b'5'),
            (7, b'6'),
            (8, b'7'),
            (9, b'8'),
            (10, b'9'),
            (11, b'0'),
        ];
        for (evdev, ascii_digit) in digits {
            assert_eq!(
                map_evdev_to_win32_key(0, evdev),
                Some(Win32KeyMapping {
                    virtual_key: u16::from(ascii_digit),
                    scan_code: evdev as u16,
                    is_extended: false,
                })
            );
        }

        // Function keys F1..F12
        let fkeys = [
            (59, 0x70, 0x3B),
            (60, 0x71, 0x3C),
            (61, 0x72, 0x3D),
            (62, 0x73, 0x3E),
            (63, 0x74, 0x3F),
            (64, 0x75, 0x40),
            (65, 0x76, 0x41),
            (66, 0x77, 0x42),
            (67, 0x78, 0x43),
            (68, 0x79, 0x44),
            (87, 0x7A, 0x57),
            (88, 0x7B, 0x58),
        ];
        for (evdev, expected_vk, expected_scan) in fkeys {
            assert_eq!(
                map_evdev_to_win32_key(0, evdev),
                Some(Win32KeyMapping {
                    virtual_key: expected_vk,
                    scan_code: expected_scan,
                    is_extended: false,
                })
            );
        }

        // Left & right modifiers
        assert_eq!(
            map_evdev_to_win32_key(0, 42),
            Some(Win32KeyMapping {
                virtual_key: 0xA0,
                scan_code: 0x2A,
                is_extended: false,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 54),
            Some(Win32KeyMapping {
                virtual_key: 0xA1,
                scan_code: 0x36,
                is_extended: false,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 29),
            Some(Win32KeyMapping {
                virtual_key: 0xA2,
                scan_code: 0x1D,
                is_extended: false,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 97),
            Some(Win32KeyMapping {
                virtual_key: 0xA3,
                scan_code: 0x1D,
                is_extended: true,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 56),
            Some(Win32KeyMapping {
                virtual_key: 0xA4,
                scan_code: 0x38,
                is_extended: false,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 100),
            Some(Win32KeyMapping {
                virtual_key: 0xA5,
                scan_code: 0x38,
                is_extended: true,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 125),
            Some(Win32KeyMapping {
                virtual_key: 0x5B,
                scan_code: 0x5B,
                is_extended: true,
            })
        );
        assert_eq!(
            map_evdev_to_win32_key(0, 126),
            Some(Win32KeyMapping {
                virtual_key: 0x5C,
                scan_code: 0x5C,
                is_extended: true,
            })
        );

        // Safe fallback when scancode == 0:
        // Lowercase 'q' (0x71) must map to VK_Q (0x51), NEVER VK_F2 (0x71).
        let q_fallback = map_evdev_to_win32_key(u32::from(b'q'), 0).unwrap();
        assert_eq!(q_fallback.virtual_key, 0x51);
        assert_ne!(q_fallback.virtual_key, 0x71);
        assert_eq!(q_fallback.scan_code, 0x10);
        assert!(!q_fallback.is_extended);

        // X11 Enter keysym 0xFF0D must map to VK_RETURN (0x0D), NEVER leak 0xFF0D.
        let enter_fallback = map_evdev_to_win32_key(0xFF0D, 0).unwrap();
        assert_eq!(enter_fallback.virtual_key, 0x0D);
        assert_ne!(enter_fallback.virtual_key, 0xFF0D);
        assert_eq!(enter_fallback.scan_code, 0x1C);
        assert!(!enter_fallback.is_extended);

        // Unmapped keys return None and emit zero SendInput packets rather than corrupt scancodes.
        assert_eq!(map_evdev_to_win32_key(0x1F600, 0), None);
        assert_eq!(map_scancode_to_win32_vk(0x1F600, 0), (0, 0, false));
        let unmapped_ev = InputEvent::KeyEvent {
            key_code: 0x1F600,
            scancode: 0,
            state: ElementState::Pressed,
            modifiers: KeyModifiers::default(),
        };
        assert!(
            translate_input_event_to_win32(&unmapped_ev, 1920, 1080)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn test_win32_multimonitor_normalized_and_negative_origin_pointer_mapping() {
        let monitors = vec![
            MonitorInfo {
                monitor_id: 1,
                name: r"\\.\DISPLAY2".to_string(),
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080,
                refresh_rate_hz: 60,
                scale_factor: 1.0,
                is_primary: false,
            },
            MonitorInfo {
                monitor_id: 2,
                name: r"\\.\DISPLAY1".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                refresh_rate_hz: 60,
                scale_factor: 1.0,
                is_primary: true,
            },
        ];

        let bounds = compute_win32_virtual_desktop_bounds(&monitors).unwrap();
        assert_eq!(
            bounds,
            Win32VirtualDesktopBounds {
                origin_x: -1920,
                origin_y: 0,
                width: 3840,
                height: 1080,
            }
        );

        let layout = Win32OutputLayout {
            monitors: monitors.clone(),
            active_monitor_id: 2,
            virtual_desktop: Some(bounds),
        };

        // Left monitor (-1920, 0, 1920x1080): normalized (0.0, 0.0) -> (0, 0)
        let left_origin = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 1,
                x: 0.0,
                y: 0.0,
                is_absolute: true,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            left_origin,
            vec![TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK,
            }]
        );

        // Left monitor normalized (1.0, 1.0) -> global (-1, 1079) -> shifted (1919, 1079) out of 3839x1079
        let expected_left_max_x = ((1919.0_f64 * 65535.0) / 3839.0).round() as i32;
        let left_max = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 1,
                x: 1.0,
                y: 1.0,
                is_absolute: true,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            left_max,
            vec![TranslatedWin32Input::Mouse {
                dx: expected_left_max_x,
                dy: 65535,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK,
            }]
        );

        // Primary monitor (0, 0, 1920x1080): normalized (0.0, 0.0) -> global (0, 0) -> shifted (1920, 0)
        let expected_primary_min_x = ((1920.0_f64 * 65535.0) / 3839.0).round() as i32;
        let primary_origin = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 2,
                x: 0.0,
                y: 0.0,
                is_absolute: true,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            primary_origin,
            vec![TranslatedWin32Input::Mouse {
                dx: expected_primary_min_x,
                dy: 0,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK,
            }]
        );

        // Primary monitor normalized (1.0, 1.0) -> (65535, 65535)
        let primary_max = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 2,
                x: 1.0,
                y: 1.0,
                is_absolute: true,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            primary_max,
            vec![TranslatedWin32Input::Mouse {
                dx: 65535,
                dy: 65535,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE
                    | WIN32_MOUSEEVENTF_ABSOLUTE
                    | WIN32_MOUSEEVENTF_VIRTUALDESK,
            }]
        );

        // Pixel-space coordinates on left monitor (1919.0, 1079.0) match normalized (1.0, 1.0)
        assert_eq!(
            map_win32_output_pointer_to_virtual_desktop(1919.0, 1079.0, 1, &layout, 1920, 1080),
            (expected_left_max_x, 65535)
        );

        // Relative motion (`is_absolute = false`): rounded finite deltas, no ABSOLUTE/VIRTUALDESK
        let rel_move = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 1,
                x: -12.6,
                y: 7.4,
                is_absolute: false,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            rel_move,
            vec![TranslatedWin32Input::Mouse {
                dx: -13,
                dy: 7,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE,
            }]
        );

        // Non-finite relative motion clamps to (0, 0)
        let rel_nan = translate_input_event_to_win32_in_layout(
            &InputEvent::MouseMove {
                monitor_id: 1,
                x: f64::NAN,
                y: f64::INFINITY,
                is_absolute: false,
            },
            &layout,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            rel_nan,
            vec![TranslatedWin32Input::Mouse {
                dx: 0,
                dy: 0,
                mouse_data: 0,
                flags: WIN32_MOUSEEVENTF_MOVE,
            }]
        );

        // WindowsSendInputInjector layout + screen-size interior mutability
        let injector = WindowsSendInputInjector::new(1280, 720);
        injector.set_screen_size(1920, 1080);
        assert_eq!(
            injector.virtual_desktop_bounds(),
            Win32VirtualDesktopBounds {
                origin_x: 0,
                origin_y: 0,
                width: 1920,
                height: 1080,
            }
        );
        injector.set_output_layout(monitors, 1);
        assert_eq!(injector.virtual_desktop_bounds(), bounds);
        injector
            .inject_input(&InputEvent::MouseMove {
                monitor_id: 1,
                x: 0.5,
                y: 0.5,
                is_absolute: true,
            })
            .unwrap();
        assert_eq!(injector.injected_count(), 1);
    }

    #[test]
    fn test_win32_non_live_virtual_desktop_bounds_uses_screen_size_without_layout() {
        let injector = WindowsSendInputInjector::new(1280, 720);
        assert_eq!(
            injector.virtual_desktop_bounds(),
            Win32VirtualDesktopBounds {
                origin_x: 0,
                origin_y: 0,
                width: 1280,
                height: 720,
            }
        );

        injector.set_screen_size(2560, 1440);
        let bounds = injector.virtual_desktop_bounds();
        assert_eq!(
            bounds,
            Win32VirtualDesktopBounds {
                origin_x: 0,
                origin_y: 0,
                width: 2560,
                height: 1440,
            }
        );

        let layout = Win32OutputLayout {
            monitors: Vec::new(),
            active_monitor_id: 0,
            virtual_desktop: Some(bounds),
        };
        let center_event = InputEvent::MouseMove {
            monitor_id: 0,
            x: 1280.0,
            y: 720.0,
            is_absolute: true,
        };
        let translated =
            translate_input_event_to_win32_in_layout(&center_event, &layout, 2560, 1440).unwrap();
        assert_eq!(translated.len(), 1);
        match &translated[0] {
            TranslatedWin32Input::Mouse { dx, dy, .. } => {
                assert!(
                    (*dx - 32768).abs() <= 40,
                    "expected center dx near 32768, got {dx}"
                );
                assert!(
                    (*dy - 32768).abs() <= 40,
                    "expected center dy near 32768, got {dy}"
                );
            }
            other => panic!("expected mouse translation, got {other:?}"),
        }

        injector.inject_input(&center_event).unwrap();
        assert_eq!(injector.injected_count(), 1);
    }

    #[test]
    fn test_select_best_win32_display_mode_and_non_live_guard() {
        let modes = vec![
            Win32DisplayMode {
                width: 1920,
                height: 1080,
                bits_per_pel: 16,
                refresh_rate_hz: 144,
            },
            Win32DisplayMode {
                width: 1920,
                height: 1080,
                bits_per_pel: 32,
                refresh_rate_hz: 60,
            },
            Win32DisplayMode {
                width: 1920,
                height: 1080,
                bits_per_pel: 32,
                refresh_rate_hz: 120,
            },
            Win32DisplayMode {
                width: 2560,
                height: 1440,
                bits_per_pel: 32,
                refresh_rate_hz: 165,
            },
        ];

        assert_eq!(
            select_best_win32_display_mode(&modes, 1920, 1080),
            Some(Win32DisplayMode {
                width: 1920,
                height: 1080,
                bits_per_pel: 32,
                refresh_rate_hz: 120,
            })
        );
        // 16-bpp only or mismatched resolution/aspect -> None.
        assert_eq!(
            select_best_win32_display_mode(
                &[Win32DisplayMode {
                    width: 1280,
                    height: 720,
                    bits_per_pel: 16,
                    refresh_rate_hz: 60,
                }],
                1280,
                720
            ),
            None
        );
        assert_eq!(select_best_win32_display_mode(&modes, 1920, 1200), None);

        // Non-live WindowsDxgiCapturer::new(...) must return Unsupported without touching Win32.
        let mut capturer = WindowsDxgiCapturer::new(1, 1920, 1080).unwrap();
        let outcome = capturer
            .apply_resize_request(1, 1280, 720, 1.25)
            .expect("valid resize on non-live capturer should return Ok(Unsupported)");
        assert!(
            matches!(outcome, ResizeOutcome::Unsupported(_)),
            "expected ResizeOutcome::Unsupported for non-live capturer, got {outcome:?}"
        );
        // Invalid dimensions still fail validation before live-mode check.
        assert!(capturer.apply_resize_request(1, 100, 100, 1.0).is_err());
    }

    #[test]
    fn test_dxgi_resize_target_guard_and_refreshed_scale_preservation() {
        assert_eq!(resolve_dxgi_resize_target_index(0, 2, 1), Ok(1));
        assert_eq!(resolve_dxgi_resize_target_index(2, 2, 1), Ok(1));

        let mismatch_err = resolve_dxgi_resize_target_index(1, 2, 1)
            .expect_err("resize targeting uncaptured monitor must be rejected");
        assert!(
            mismatch_err.contains('1') && mismatch_err.contains('2'),
            "expected mismatch error to mention both requested (1) and captured (2) IDs, got: {mismatch_err}"
        );

        let refreshed_monitors = vec![
            MonitorInfo {
                monitor_id: 1,
                name: "DISPLAY1".to_string(),
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                scale_factor: 1.5,
                refresh_rate_hz: 144,
                is_primary: true,
            },
            MonitorInfo {
                monitor_id: 2,
                name: "DISPLAY2".to_string(),
                x: 2560,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                refresh_rate_hz: 60,
                is_primary: false,
            },
        ];
        let fallback = ResolvedDxgiMonitorState {
            origin_x: 2560,
            origin_y: 0,
            width: 1920,
            height: 1080,
            refresh_rate_hz: 60,
            scale_factor: 1.75,
        };

        let resolved = resolve_refreshed_dxgi_monitor_state(&refreshed_monitors, 2, 1, fallback);
        assert_eq!(
            resolved,
            ResolvedDxgiMonitorState {
                origin_x: 2560,
                origin_y: 0,
                width: 1920,
                height: 1080,
                refresh_rate_hz: 60,
                scale_factor: 1.0,
            }
        );

        let empty_resolved = resolve_refreshed_dxgi_monitor_state(&[], 2, 1, fallback);
        assert_eq!(empty_resolved, fallback);
    }
}
