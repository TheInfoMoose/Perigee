//! Operating system display capture and input injection backends.

use anyhow::Result;

use perigee_protocol::{MonitorInfo, PixelFormat};

use crate::{CaptureBackendType, CapturedFrame};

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
    MAX_DXGI_RECOVERY_ATTEMPTS, TranslatedWin32Input, VK_CONTROL_CODE, VK_LWIN_CODE, VK_MENU_CODE,
    VK_SHIFT_CODE, WIN32_KEYEVENTF_EXTENDEDKEY, WIN32_KEYEVENTF_KEYUP, WIN32_KEYEVENTF_SCANCODE,
    WIN32_KEYEVENTF_UNICODE, WIN32_MOUSEEVENTF_ABSOLUTE, WIN32_MOUSEEVENTF_HWHEEL,
    WIN32_MOUSEEVENTF_LEFTDOWN, WIN32_MOUSEEVENTF_LEFTUP, WIN32_MOUSEEVENTF_MIDDLEDOWN,
    WIN32_MOUSEEVENTF_MIDDLEUP, WIN32_MOUSEEVENTF_MOVE, WIN32_MOUSEEVENTF_RIGHTDOWN,
    WIN32_MOUSEEVENTF_RIGHTUP, WIN32_MOUSEEVENTF_VIRTUALDESK, WIN32_MOUSEEVENTF_WHEEL,
    WIN32_MOUSEEVENTF_XDOWN, WIN32_MOUSEEVENTF_XUP, WIN32_WHEEL_DELTA, WIN32_XBUTTON1,
    WIN32_XBUTTON2, Win32KeyMapping, Win32OutputLayout, Win32VirtualDesktopBounds,
    WindowsDxgiCapturer, WindowsDxgiSurfaceDescriptor, WindowsSendInputInjector,
    build_dxgi_monitor_list, classify_dxgi_acquire_hresult, compute_win32_virtual_desktop_bounds,
    copy_dxgi_staging_rows, encode_win32_modifier_transitions, enumerate_windows_outputs,
    format_windows_monitor_list, map_dxgi_format_to_wire, map_evdev_to_win32_key,
    map_scancode_to_win32_vk, map_win32_output_pointer_to_virtual_desktop,
    normalize_win32_absolute_coords, normalize_win32_virtual_desktop_coords,
    translate_input_event_to_win32, translate_input_event_to_win32_in_layout,
};
pub use windows_worker::{
    DesktopSyncAction, SpawnedWindowsWorker, WINDOWS_NO_CONSOLE_SESSION,
    WINDOWS_SESSION_POLL_INTERVAL, WINDOWS_WORKER_EXIT_TIMEOUT, WINDOWS_WORKER_MAX_CONNECT_RETRIES,
    WindowsSessionDecision, WindowsWorkerCapturer, WindowsWorkerCommand,
    WindowsWorkerInputInjector, WindowsWorkerRecoveryAction, WindowsWorkerSpawner,
    WindowsWorkerStopper, decide_desktop_sync_action, decide_windows_session_action,
    decide_windows_worker_recovery,
};
#[cfg(target_os = "windows")]
pub use windows_worker::{Win32WtsSpawner, query_worker_session_ids, sync_thread_to_input_desktop};
#[cfg(target_os = "linux")]
pub use worker::{WorkerCapturer, WorkerCommand, WorkerStopper};
pub use worker_pipe::{
    LayoutSink, WORKER_MAX_PIPE_FRAME_BYTES, WorkerMessage, read_worker_frame,
    read_worker_input_event, read_worker_message, write_worker_frame, write_worker_input_event,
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
}
