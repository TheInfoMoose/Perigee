//! Operating system display capture and input injection backends.

use anyhow::{Result, bail};

use perigee_protocol::{MonitorInfo, PixelFormat, TopologyMessage};

use crate::{CaptureBackendType, CapturedFrame};

/// Minimum accepted dynamic display resize width in pixels.
pub const MIN_RESIZE_WIDTH: u32 = 320;
/// Minimum accepted dynamic display resize height in pixels.
pub const MIN_RESIZE_HEIGHT: u32 = 240;
/// Maximum accepted dynamic display resize width in pixels.
pub const MAX_RESIZE_WIDTH: u32 = 7680;
/// Maximum accepted dynamic display resize height in pixels.
pub const MAX_RESIZE_HEIGHT: u32 = 4320;
/// Minimum normalized display scale factor.
pub const MIN_RESIZE_SCALE_FACTOR: f32 = 0.5;
/// Maximum normalized display scale factor.
pub const MAX_RESIZE_SCALE_FACTOR: f32 = 4.0;

/// Outcome of a host capture backend handling a client `ResizeRequest`.
#[derive(Debug, Clone, PartialEq)]
pub enum ResizeOutcome {
    /// Display mode/dimensions changed; contains the authoritative post-resize monitor layout.
    Applied(Vec<MonitorInfo>),
    /// Backend or output cannot dynamically apply the requested mode; session continues uninterrupted.
    Unsupported(String),
}

/// Validates requested resize dimensions and normalizes `scale_factor`.
///
/// Non-finite or non-positive scale factors default to `1.0`; positive finite scale factors are
/// clamped to `MIN_RESIZE_SCALE_FACTOR..=MAX_RESIZE_SCALE_FACTOR`.
pub fn validate_and_normalize_resize_request(
    width: u32,
    height: u32,
    scale_factor: f32,
) -> Result<(u32, u32, f32)> {
    if !(MIN_RESIZE_WIDTH..=MAX_RESIZE_WIDTH).contains(&width) {
        bail!("invalid resize width {width}: expected {MIN_RESIZE_WIDTH}..={MAX_RESIZE_WIDTH}");
    }
    if !(MIN_RESIZE_HEIGHT..=MAX_RESIZE_HEIGHT).contains(&height) {
        bail!("invalid resize height {height}: expected {MIN_RESIZE_HEIGHT}..={MAX_RESIZE_HEIGHT}");
    }
    let normalized_scale = if !scale_factor.is_finite() || scale_factor <= 0.0 {
        1.0
    } else {
        scale_factor.clamp(MIN_RESIZE_SCALE_FACTOR, MAX_RESIZE_SCALE_FACTOR)
    };
    Ok((width, height, normalized_scale))
}

/// Computes the ordered [`TopologyMessage`] diff between `previous` and `current` monitor layouts.
///
/// Emits `DisplayRemoved` (in `previous` order), `DisplayAdded` (in `current` order), and
/// `DisplayLayout` whenever `previous != current`; returns an empty `Vec` when unchanged.
pub fn diff_monitor_layouts(
    previous: &[MonitorInfo],
    current: &[MonitorInfo],
) -> Vec<TopologyMessage> {
    if previous == current {
        return Vec::new();
    }

    let mut messages = Vec::new();
    for prev in previous {
        if !current.iter().any(|m| m.monitor_id == prev.monitor_id) {
            messages.push(TopologyMessage::DisplayRemoved {
                monitor_id: prev.monitor_id,
            });
        }
    }
    for curr in current {
        if !previous.iter().any(|m| m.monitor_id == curr.monitor_id) {
            messages.push(TopologyMessage::DisplayAdded(curr.clone()));
        }
    }
    messages.push(TopologyMessage::DisplayLayout {
        monitors: current.to_vec(),
    });
    messages
}

/// Standard DRM FourCC code for 32-bit `XRGB8888` (`[31:0] x:R:G:B 8:8:8:8` little-endian -> `BGRA8` in memory).
pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
/// Standard DRM FourCC code for 32-bit `ARGB8888` (`[31:0] A:R:G:B 8:8:8:8` little-endian -> `BGRA8` in memory).
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
/// Standard DRM FourCC code for 32-bit `XBGR8888` (`[31:0] x:B:G:R 8:8:8:8` little-endian -> `RGBA8` in memory).
pub const DRM_FORMAT_XBGR8888: u32 = u32::from_le_bytes(*b"XB24");
/// Standard DRM FourCC code for 32-bit `ABGR8888` (`[31:0] A:B:G:R 8:8:8:8` little-endian -> `RGBA8` in memory).
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
/// Standard DRM FourCC code for 2-plane `NV12` YCbCr 4:2:0.
pub const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");

/// Maps a DRM FourCC code to the corresponding wire [`PixelFormat`].
pub fn map_drm_fourcc_to_pixel_format(fourcc: u32) -> Option<PixelFormat> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(drm_fmt) = drm_fourcc::DrmFourcc::try_from(fourcc) {
            return match drm_fmt {
                drm_fourcc::DrmFourcc::Xrgb8888 | drm_fourcc::DrmFourcc::Argb8888 => {
                    Some(PixelFormat::Bgra8)
                }
                drm_fourcc::DrmFourcc::Xbgr8888 | drm_fourcc::DrmFourcc::Abgr8888 => {
                    Some(PixelFormat::Rgba8)
                }
                drm_fourcc::DrmFourcc::Nv12 => Some(PixelFormat::NV12),
                drm_fourcc::DrmFourcc::Yuv420 => Some(PixelFormat::YUV420P),
                drm_fourcc::DrmFourcc::Yuv444 => Some(PixelFormat::YUV444P),
                _ => None,
            };
        }
    }

    match fourcc {
        DRM_FORMAT_XRGB8888 | DRM_FORMAT_ARGB8888 => Some(PixelFormat::Bgra8),
        DRM_FORMAT_XBGR8888 | DRM_FORMAT_ABGR8888 => Some(PixelFormat::Rgba8),
        DRM_FORMAT_NV12 => Some(PixelFormat::NV12),
        _ => None,
    }
}

/// Abstract Host Display Frame Capturer Interface.
pub trait FrameCapturer: Send + Sync {
    /// Returns the active [`CaptureBackendType`] for this capturer.
    fn backend_type(&self) -> CaptureBackendType;

    /// Returns `true` if the initial display probe detected a running display server,
    /// or `false` if the probe did not find one.
    fn is_live_display(&self) -> bool;

    /// Enumerates the display monitors visible to this capture backend.
    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>>;

    /// Returns the next [`CapturedFrame`] from this capture backend.
    fn capture_next_frame(&mut self) -> Result<CapturedFrame>;

    /// Applies a client dynamic display resize request if supported by this capture backend.
    fn apply_resize_request(
        &mut self,
        _monitor_id: u32,
        _width: u32,
        _height: u32,
        _scale_factor: f32,
    ) -> Result<ResizeOutcome> {
        Ok(ResizeOutcome::Unsupported(format!(
            "{:?} backend does not support dynamic display resize",
            self.backend_type()
        )))
    }
}

#[cfg(target_os = "linux")]
pub mod broker;
pub mod evdev;
pub mod macos;
#[cfg(target_os = "linux")]
pub mod uinput;
pub mod wayland_dmabuf;
#[cfg(target_os = "linux")]
pub mod wayland_shm;
pub mod windows;
pub mod windows_worker;
#[cfg(target_os = "linux")]
pub mod worker;
pub mod worker_pipe;

#[cfg(target_os = "linux")]
pub use broker::{
    BrokerSpawnRequest, BrokerSpawnedWorker, CaptureBroker, DEFAULT_BROKER_SOCKET_PATH,
    MAX_BROKER_CONCURRENT_WORKERS, format_spawn_request, parse_spawn_request,
    recv_response_with_fds, request_broker_worker, send_response_with_fds,
    validate_non_root_session,
};
pub use evdev::{
    EVDEV_BTN_EXTRA, EVDEV_BTN_LEFT, EVDEV_BTN_MIDDLE, EVDEV_BTN_RIGHT, EVDEV_BTN_SIDE,
    NormalizedPointerCoords, mouse_button_to_evdev, normalize_pointer_coordinates,
    translate_key_to_evdev_scancode,
};
pub use macos::{
    CG_EVENT_FLAG_MASK_ALTERNATE, CG_EVENT_FLAG_MASK_COMMAND, CG_EVENT_FLAG_MASK_CONTROL,
    CG_EVENT_FLAG_MASK_SHIFT, CV_PIXEL_FORMAT_32BGRA, CV_PIXEL_FORMAT_32RGBA, CV_PIXEL_FORMAT_420F,
    CV_PIXEL_FORMAT_420V, CV_PIXEL_FORMAT_Y420, CV_PIXEL_FORMAT_Y444, CgMouseEventKind,
    IoSurfacePlaneDescriptor, MacOsCgEventInjector, MacOsIoSurfaceDescriptor,
    MacOsScreenCaptureKitCapturer, TranslatedCgEvent, map_cv_pixel_format_to_wire,
    map_scancode_to_macos_keycode, translate_input_event_to_cg, translate_modifiers_to_cg_flags,
};
#[cfg(target_os = "linux")]
pub use uinput::{
    UINPUT_ABS_MAX, UinputInjector, compute_virtual_desktop_bounds, encode_input_event,
    encode_uinput_user_dev, map_output_pointer_to_abs, map_relative_pointer_delta,
};
pub use wayland_dmabuf::{CaptureMode, parse_capture_mode};
#[cfg(target_os = "linux")]
pub use wayland_dmabuf::{
    ExtDmabufCapturer, WaylandCapturer, pick_dmabuf_format, resolve_render_node_from_dev_t,
};
#[cfg(target_os = "linux")]
pub use wayland_shm::{
    CaptureCancel, WaylandShmCapturer, pick_shm_format, shm_format_to_pixel_format,
};
pub use windows::{
    DXGI_ACQUIRE_TIMEOUT_MS, DXGI_ERROR_ACCESS_LOST_RAW, DXGI_ERROR_DEVICE_REMOVED_RAW,
    DXGI_ERROR_DEVICE_RESET_RAW, DXGI_ERROR_WAIT_TIMEOUT_RAW, DXGI_FORMAT_B8G8R8A8_UNORM_RAW,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_RAW, DXGI_FORMAT_NV12_RAW, DXGI_FORMAT_R8G8B8A8_UNORM_RAW,
    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB_RAW, DxgiAcquireOutcome, DxgiOutputDesc, DxgiSubresourceLayout,
    MAX_DXGI_RECOVERY_ATTEMPTS, ResolvedDxgiMonitorState, TranslatedWin32Input, VK_CONTROL_CODE,
    VK_LWIN_CODE, VK_MENU_CODE, VK_SHIFT_CODE, WIN32_KEYEVENTF_EXTENDEDKEY, WIN32_KEYEVENTF_KEYUP,
    WIN32_KEYEVENTF_SCANCODE, WIN32_KEYEVENTF_UNICODE, WIN32_MOUSEEVENTF_ABSOLUTE,
    WIN32_MOUSEEVENTF_HWHEEL, WIN32_MOUSEEVENTF_LEFTDOWN, WIN32_MOUSEEVENTF_LEFTUP,
    WIN32_MOUSEEVENTF_MIDDLEDOWN, WIN32_MOUSEEVENTF_MIDDLEUP, WIN32_MOUSEEVENTF_MOVE,
    WIN32_MOUSEEVENTF_RIGHTDOWN, WIN32_MOUSEEVENTF_RIGHTUP, WIN32_MOUSEEVENTF_VIRTUALDESK,
    WIN32_MOUSEEVENTF_WHEEL, WIN32_MOUSEEVENTF_XDOWN, WIN32_MOUSEEVENTF_XUP, WIN32_WHEEL_DELTA,
    WIN32_XBUTTON1, WIN32_XBUTTON2, Win32DisplayMode, Win32KeyMapping, Win32OutputLayout,
    Win32VirtualDesktopBounds, WindowsDxgiCapturer, WindowsDxgiSurfaceDescriptor,
    WindowsSendInputInjector, build_dxgi_monitor_list, classify_dxgi_acquire_hresult,
    compute_win32_virtual_desktop_bounds, copy_dxgi_staging_rows,
    encode_win32_modifier_transitions, enumerate_windows_outputs, format_windows_monitor_list,
    map_dxgi_format_to_wire, map_evdev_to_win32_key, map_scancode_to_win32_vk,
    map_win32_output_pointer_to_virtual_desktop, normalize_win32_absolute_coords,
    normalize_win32_virtual_desktop_coords, resolve_dxgi_resize_target_index,
    resolve_refreshed_dxgi_monitor_state, select_best_win32_display_mode,
    translate_input_event_to_win32, translate_input_event_to_win32_in_layout,
};
pub use windows_worker::{
    DesktopSyncAction, SpawnedWindowsWorker, WINDOWS_NO_CONSOLE_SESSION,
    WINDOWS_SESSION_POLL_INTERVAL, WINDOWS_WORKER_EXIT_TIMEOUT, WINDOWS_WORKER_MAX_CONNECT_RETRIES,
    WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES, WindowsSessionDecision, WindowsWorkerCapturer,
    WindowsWorkerCommand, WindowsWorkerInputInjector, WindowsWorkerRecoveryAction,
    WindowsWorkerSpawner, WindowsWorkerStopper, decide_desktop_sync_action,
    decide_windows_session_action, decide_windows_worker_recovery,
};
#[cfg(target_os = "windows")]
pub use windows_worker::{Win32WtsSpawner, query_worker_session_ids, sync_thread_to_input_desktop};
#[cfg(target_os = "linux")]
pub use worker::{WorkerCapturer, WorkerCommand, WorkerStopper};
pub use worker_pipe::{
    LayoutSink, WORKER_MAX_PIPE_FRAME_BYTES, WORKER_MAX_RESIZE_REASON_BYTES, WorkerMessage,
    WorkerResizeRequest, WorkerResizeResult, WorkerStdinMessage, read_worker_frame,
    read_worker_input_event, read_worker_message, read_worker_stdin_message, write_worker_frame,
    write_worker_input_event, write_worker_resize_request, write_worker_resize_result,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_drm_fourcc_mapping() {
        assert_eq!(
            map_drm_fourcc_to_pixel_format(DRM_FORMAT_XRGB8888),
            Some(PixelFormat::Bgra8)
        );
        assert_eq!(
            map_drm_fourcc_to_pixel_format(DRM_FORMAT_ARGB8888),
            Some(PixelFormat::Bgra8)
        );
        assert_eq!(
            map_drm_fourcc_to_pixel_format(DRM_FORMAT_XBGR8888),
            Some(PixelFormat::Rgba8)
        );
        assert_eq!(
            map_drm_fourcc_to_pixel_format(DRM_FORMAT_ABGR8888),
            Some(PixelFormat::Rgba8)
        );
        assert_eq!(
            map_drm_fourcc_to_pixel_format(DRM_FORMAT_NV12),
            Some(PixelFormat::NV12)
        );
        assert_eq!(map_drm_fourcc_to_pixel_format(0), None);
    }

    #[test]
    fn test_validate_and_normalize_resize_request_and_diff_monitor_layouts() {
        // Dimension bounds checks.
        assert!(validate_and_normalize_resize_request(MIN_RESIZE_WIDTH - 1, 720, 1.0).is_err());
        assert!(validate_and_normalize_resize_request(MAX_RESIZE_WIDTH + 1, 720, 1.0).is_err());
        assert!(validate_and_normalize_resize_request(1280, MIN_RESIZE_HEIGHT - 1, 1.0).is_err());
        assert!(validate_and_normalize_resize_request(1280, MAX_RESIZE_HEIGHT + 1, 1.0).is_err());

        // Scale factor normalization: NaN / non-positive -> 1.0, low/high -> clamped.
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, f32::NAN).unwrap(),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, f32::INFINITY).unwrap(),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, -2.0).unwrap(),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, 0.0).unwrap(),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, 0.25).unwrap(),
            (1920, 1080, MIN_RESIZE_SCALE_FACTOR)
        );
        assert_eq!(
            validate_and_normalize_resize_request(1920, 1080, 8.0).unwrap(),
            (1920, 1080, MAX_RESIZE_SCALE_FACTOR)
        );
        assert_eq!(
            validate_and_normalize_resize_request(2560, 1440, 1.5).unwrap(),
            (2560, 1440, 1.5)
        );

        let m1 = MonitorInfo {
            monitor_id: 1,
            name: "DP-1".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_rate_hz: 60,
            is_primary: true,
        };
        let m2 = MonitorInfo {
            monitor_id: 2,
            name: "HDMI-1".to_string(),
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_rate_hz: 60,
            is_primary: false,
        };
        let m3 = MonitorInfo {
            monitor_id: 3,
            name: "Virtual-1".to_string(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.25,
            refresh_rate_hz: 120,
            is_primary: false,
        };

        // Unchanged layout -> empty Vec.
        assert!(
            diff_monitor_layouts(std::slice::from_ref(&m1), std::slice::from_ref(&m1)).is_empty()
        );
        assert!(diff_monitor_layouts(&[], &[]).is_empty());

        // Geometry change on existing monitor -> DisplayLayout only.
        let mut m1_resized = m1.clone();
        m1_resized.width = 2560;
        m1_resized.height = 1440;
        assert_eq!(
            diff_monitor_layouts(std::slice::from_ref(&m1), std::slice::from_ref(&m1_resized)),
            vec![TopologyMessage::DisplayLayout {
                monitors: vec![m1_resized],
            }]
        );

        // Monitor 2 removed and Monitor 3 added -> DisplayRemoved, DisplayAdded, DisplayLayout.
        assert_eq!(
            diff_monitor_layouts(&[m1.clone(), m2.clone()], &[m1.clone(), m3.clone()]),
            vec![
                TopologyMessage::DisplayRemoved { monitor_id: 2 },
                TopologyMessage::DisplayAdded(m3.clone()),
                TopologyMessage::DisplayLayout {
                    monitors: vec![m1, m3],
                },
            ]
        );
    }
}
