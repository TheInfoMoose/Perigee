//! `perigee-host`: Remote Host Capture, Encoding, Input & Daemon Crate.
//!
//! On Linux Wayland, live and follow-seat sessions capture outputs via `ext-image-copy-capture-v1`
//! (DMA-BUF via `zwp_linux_dmabuf_v1` + `gbm` with automatic `wl_shm` fallback), encode compressed
//! AV1 via GStreamer (`encoder_gst`, `vaav1enc` hardware VA-API with `av1enc` software fallback),
//! inject multi-output input through `/dev/uinput`, and follow the active `seat0` session across
//! greeter and user sessions via the privilege-separated `capture-broker`.
//!
//! Offline `MediaMode::StandIn` sessions retain deterministic synthetic frame capture and
//! `RawVideoEncoder` for cross-platform unit and loopback tests; Windows/macOS live capture and
//! audio capture remain stand-ins pending later phases.
//!
//! Coordinates host session management (`daemon`, `host`), platform capture and input backends
//! (`backends`), video encoding (`encoder`, `encoder_gst`), headless DRM probing (`headless`),
//! seat discovery (`seat`), Windows SCM integration (`windows_service`), and audio stubs (`audio`).

use anyhow::Result;

use perigee_protocol::{InputEvent, PixelFormat};

pub mod audio;
pub use audio::{
    HostAudioCapturer, OPUS_CHANNELS, OPUS_FRAME_INTERVAL_MS, OPUS_PAYLOAD_BYTES,
    OPUS_SAMPLE_RATE_HZ,
};

pub mod auth;
#[cfg(target_os = "windows")]
pub use auth::Win32LogonAuthenticator;
#[cfg(target_os = "linux")]
pub use auth::{LinuxBrokerOsAuthenticator, PamAuthenticator};
pub use auth::{
    MAX_AUTH_PASSWORD_BYTES, MAX_AUTH_USERNAME_BYTES, default_os_authenticator,
    split_windows_domain_user, validate_os_credentials,
};

pub mod backends;
#[cfg(target_os = "linux")]
pub use backends::WaylandShmCapturer;
#[cfg(target_os = "linux")]
pub use backends::wayland_shm::{format_monitor_list, list_wayland_outputs};
pub use backends::{
    CG_EVENT_FLAG_MASK_ALTERNATE, CG_EVENT_FLAG_MASK_COMMAND, CG_EVENT_FLAG_MASK_CONTROL,
    CG_EVENT_FLAG_MASK_SHIFT, CV_PIXEL_FORMAT_32BGRA, CV_PIXEL_FORMAT_32RGBA, CV_PIXEL_FORMAT_420F,
    CV_PIXEL_FORMAT_420V, CV_PIXEL_FORMAT_Y420, CV_PIXEL_FORMAT_Y444, CgMouseEventKind,
    DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB8888, DRM_FORMAT_NV12, DRM_FORMAT_XBGR8888,
    DRM_FORMAT_XRGB8888, DXGI_ACQUIRE_TIMEOUT_MS, DXGI_ERROR_ACCESS_LOST_RAW,
    DXGI_ERROR_DEVICE_REMOVED_RAW, DXGI_ERROR_DEVICE_RESET_RAW, DXGI_ERROR_WAIT_TIMEOUT_RAW,
    DXGI_FORMAT_B8G8R8A8_UNORM_RAW, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_RAW, DXGI_FORMAT_NV12_RAW,
    DXGI_FORMAT_R8G8B8A8_UNORM_RAW, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB_RAW, DxgiAcquireOutcome,
    DxgiOutputDesc, DxgiSubresourceLayout, EVDEV_BTN_EXTRA, EVDEV_BTN_LEFT, EVDEV_BTN_MIDDLE,
    EVDEV_BTN_RIGHT, EVDEV_BTN_SIDE, FrameCapturer, IoSurfacePlaneDescriptor,
    MAX_DXGI_RECOVERY_ATTEMPTS, MAX_RESIZE_HEIGHT, MAX_RESIZE_SCALE_FACTOR, MAX_RESIZE_WIDTH,
    MIN_RESIZE_HEIGHT, MIN_RESIZE_SCALE_FACTOR, MIN_RESIZE_WIDTH, MacOsCgEventInjector,
    MacOsIoSurfaceDescriptor, MacOsScreenCaptureKitCapturer, NormalizedPointerCoords,
    ResizeOutcome, ResolvedDxgiMonitorState, TranslatedCgEvent, TranslatedWin32Input,
    VK_CONTROL_CODE, VK_LWIN_CODE, VK_MENU_CODE, VK_SHIFT_CODE, WIN32_KEYEVENTF_EXTENDEDKEY,
    WIN32_KEYEVENTF_KEYUP, WIN32_KEYEVENTF_SCANCODE, WIN32_KEYEVENTF_UNICODE,
    WIN32_MOUSEEVENTF_ABSOLUTE, WIN32_MOUSEEVENTF_HWHEEL, WIN32_MOUSEEVENTF_LEFTDOWN,
    WIN32_MOUSEEVENTF_LEFTUP, WIN32_MOUSEEVENTF_MIDDLEDOWN, WIN32_MOUSEEVENTF_MIDDLEUP,
    WIN32_MOUSEEVENTF_MOVE, WIN32_MOUSEEVENTF_RIGHTDOWN, WIN32_MOUSEEVENTF_RIGHTUP,
    WIN32_MOUSEEVENTF_VIRTUALDESK, WIN32_MOUSEEVENTF_WHEEL, WIN32_MOUSEEVENTF_XDOWN,
    WIN32_MOUSEEVENTF_XUP, WIN32_WHEEL_DELTA, WIN32_XBUTTON1, WIN32_XBUTTON2, Win32DisplayMode,
    Win32KeyMapping, Win32OutputLayout, Win32VirtualDesktopBounds, WindowsDxgiCapturer,
    WindowsDxgiSurfaceDescriptor, WindowsSendInputInjector, build_dxgi_monitor_list,
    classify_dxgi_acquire_hresult, compute_win32_virtual_desktop_bounds, copy_dxgi_staging_rows,
    diff_monitor_layouts, encode_win32_modifier_transitions, enumerate_windows_outputs,
    format_windows_monitor_list, map_cv_pixel_format_to_wire, map_drm_fourcc_to_pixel_format,
    map_dxgi_format_to_wire, map_evdev_to_win32_key, map_scancode_to_macos_keycode,
    map_scancode_to_win32_vk, map_win32_output_pointer_to_virtual_desktop, mouse_button_to_evdev,
    normalize_pointer_coordinates, normalize_win32_absolute_coords,
    normalize_win32_virtual_desktop_coords, resolve_dxgi_resize_target_index,
    resolve_refreshed_dxgi_monitor_state, select_best_win32_display_mode,
    translate_input_event_to_cg, translate_input_event_to_win32,
    translate_input_event_to_win32_in_layout, translate_key_to_evdev_scancode,
    translate_modifiers_to_cg_flags, validate_and_normalize_resize_request,
};

pub mod daemon;
pub use daemon::{
    CLIENT_HELLO_TIMEOUT, HostSessionEngine, PerigeeHostDaemon, STANDIN_FRAME_HEIGHT,
    STANDIN_FRAME_WIDTH, STANDIN_MAX_RESIZE_HEIGHT, STANDIN_MAX_RESIZE_WIDTH, StandInCapturer,
    host_offered_video_codecs,
};

pub mod encoder;
pub use encoder::{
    EncoderConfig, RAW_FRAME_MAX_BYTES, RawVideoEncoder, VideoEncoder, bgra_or_rgba_to_nv12,
    fit_raw_frame,
};

#[cfg(target_os = "linux")]
pub mod encoder_gst;
#[cfg(target_os = "linux")]
pub use encoder_gst::{GstreamerAv1Encoder, GstreamerVideoEncoder};

pub mod encoder_mf;
pub use encoder_mf::{
    MediaFoundationVideoEncoder, MfBackendKind, MfEncoderCandidate, available_mf_encoder_codecs,
    select_mf_encoder_candidate,
};

pub mod headless;
pub use headless::{
    DEFAULT_VIRTUAL_DISPLAY_HEIGHT, DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ,
    DEFAULT_VIRTUAL_DISPLAY_WIDTH, DEFAULT_VKMS_DEVICE_NAME, DrmConnectorStatus,
    HeadlessProbeReport, VKMS_EDID_BLOCK_LEN, VirtualDisplayConfig, VirtualDisplayHandle,
    VirtualDisplayModeStatus, format_headless_report, format_virtual_display_created,
    probe_headless_paths, probe_headless_system, provision_vkms_device_at,
    synthesize_vkms_edid_v14, teardown_vkms_device_at, validate_virtual_display_config,
};
#[cfg(target_os = "linux")]
pub use headless::{provision_vkms_device, teardown_vkms_device};

pub mod ppm;
pub use ppm::encode_ppm;

#[cfg(target_os = "linux")]
pub mod seat;
#[cfg(target_os = "linux")]
pub use seat::{
    ActiveSession, LoginctlRunner, SystemLoginctl, find_wayland_socket, query_active_session,
};

pub mod host;
pub use host::{
    DEFAULT_BIND_ADDR, DEFAULT_NODE_NAME, HOST_USAGE, HostAdmin, HostCommand, HostOptions,
    HostTool, PairArgs, TrustFileAuthorizer, bind_host, host_config_dir, parse_host_args,
    resolve_host_command, run_host, run_host_admin, run_host_pair, run_host_tool, shutdown_signal,
};

pub mod windows_service;
pub use windows_service::{
    ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, SERVICE_CONTROL_INTERROGATE_CODE,
    SERVICE_CONTROL_SHUTDOWN_CODE, SERVICE_CONTROL_STOP_CODE, ServiceControlAction,
    ServiceLifecycleState, ServiceRunOutcome, WINDOWS_SERVICE_NAME, classify_dispatcher_error,
    classify_service_control, run_service_lifecycle, try_run_windows_service,
};

/// Operating System Display & Frame Capture Backend
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBackendType {
    /// Linux Wayland capture backend selector
    WaylandPipeWire,
    /// Windows DXGI Desktop Duplication backend selector
    WindowsDxgi,
    /// macOS ScreenCaptureKit backend selector
    MacOsScreenCaptureKit,
    /// Linux X11 SHM backend selector
    X11Fallback,
}

/// Which media backends a host session uses (`perigee-host --media`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaMode {
    /// Stand-in capture, encoder and input (synthetic frames, logged input). The default, so
    /// tests and dev runs never touch a real screen or pointer.
    #[default]
    StandIn,
    /// Linux only: capture the compositor this process reaches through `WAYLAND_DISPLAY`
    /// (`ext-image-copy-capture-v1`, output 0), inject input through `/dev/uinput`, and send
    /// compressed AV1 frames at [`daemon::LIVE_AV1_FPS`].
    Live,
    /// Linux (`seat0` via logind) and Windows (active WTS console session): follow the active
    /// interactive desktop session (greeter/lock screen -> user -> greeter/lock screen) through a
    /// `capture-worker` subprocess; input via `/dev/uinput` on Linux or `SendInput` over the
    /// worker's stdin pipe on Windows. For packaged services.
    FollowSeat,
}

/// Video codec a host session uses (`perigee-host --codec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostCodec {
    /// Uncompressed raw frames (stand-in offline test fixtures only).
    Raw,
    /// AV1 video encoder (GStreamer on Linux, Media Foundation on Windows; default).
    #[default]
    Av1,
    /// H.264 baseline video encoder (GStreamer on Linux, Media Foundation on Windows).
    H264,
}

/// Raw Frame Buffer captured from Host GPU / Display Subsystem
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub frame_index: u64,
    pub timestamp_us: u64,
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixel_format: PixelFormat,
    pub data: Vec<u8>,
    pub is_dmabuf_or_metal_handle: bool,
}

/// Abstract Native Host Input Injector (Wayland Smithay, Windows SendInput & macOS CGEvent)
pub trait HostInputInjector: Send + Sync {
    fn inject_input(&self, event: &InputEvent) -> Result<()>;
}

/// Cross-Platform Native Input Injector Implementation
pub struct NativeInputInjector {
    backend: CaptureBackendType,
    live_injection_enabled: bool,
    macos_injector: Option<MacOsCgEventInjector>,
    windows_injector: Option<WindowsSendInputInjector>,
}

impl NativeInputInjector {
    /// Creates a non-live stand-in [`NativeInputInjector`] that never executes live OS
    /// `CGEventPost` or `SendInput` calls.
    pub fn new_standin(backend: CaptureBackendType) -> Self {
        let macos_injector = match backend {
            CaptureBackendType::MacOsScreenCaptureKit => {
                Some(MacOsCgEventInjector::new(2560, 1440))
            }
            _ => None,
        };
        let windows_injector = match backend {
            CaptureBackendType::WindowsDxgi => Some(WindowsSendInputInjector::new(2560, 1440)),
            _ => None,
        };
        Self {
            backend,
            live_injection_enabled: false,
            macos_injector,
            windows_injector,
        }
    }

    /// Creates a default (non-live stand-in) [`NativeInputInjector`].
    ///
    /// Use [`NativeInputInjector::new_live`] to explicitly opt in to live macOS/Windows OS
    /// input posting.
    pub fn new(backend: CaptureBackendType) -> Self {
        Self::new_standin(backend)
    }

    /// Creates a [`NativeInputInjector`] with live macOS/Windows OS input posting enabled
    /// on matching host platforms.
    pub fn new_live(backend: CaptureBackendType) -> Self {
        let macos_injector = match backend {
            CaptureBackendType::MacOsScreenCaptureKit => {
                Some(MacOsCgEventInjector::new_live(2560, 1440))
            }
            _ => None,
        };
        let windows_injector = match backend {
            CaptureBackendType::WindowsDxgi => Some(WindowsSendInputInjector::new_live(2560, 1440)),
            _ => None,
        };
        let live_injection_enabled = match backend {
            CaptureBackendType::MacOsScreenCaptureKit => cfg!(target_os = "macos"),
            CaptureBackendType::WindowsDxgi => cfg!(target_os = "windows"),
            CaptureBackendType::WaylandPipeWire | CaptureBackendType::X11Fallback => false,
        };
        Self {
            backend,
            live_injection_enabled,
            macos_injector,
            windows_injector,
        }
    }

    /// Returns `true` if live OS input posting is enabled on this injector.
    pub fn is_live_injection_enabled(&self) -> bool {
        self.live_injection_enabled
    }
}

impl HostInputInjector for NativeInputInjector {
    fn inject_input(&self, event: &InputEvent) -> Result<()> {
        match self.backend {
            CaptureBackendType::MacOsScreenCaptureKit => {
                if let Some(injector) = &self.macos_injector {
                    injector.inject_input(event)?;
                }
            }
            CaptureBackendType::WaylandPipeWire | CaptureBackendType::X11Fallback => {
                // Stand-in no-op; live Linux sessions use `UinputInjector` directly.
            }
            CaptureBackendType::WindowsDxgi => {
                if let Some(injector) = &self.windows_injector {
                    injector.inject_input(event)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use tokio::sync::mpsc;

    use perigee_protocol::{ControlMessage, HandshakeMessage, VideoCodec, WireMessage};

    #[tokio::test]
    async fn test_forced_keyframe_on_packet_loss() {
        // Verify ControlMessage::LossReport triggers force_keyframe_flag on HostSessionEngine
        let session = HostSessionEngine::new(
            "test-session".to_string(),
            CaptureBackendType::WaylandPipeWire,
            EncoderConfig::default(),
        )
        .expect("HostSessionEngine::new should succeed");
        session.force_keyframe_flag.store(false, Ordering::SeqCst);
        session
            .handle_incoming_wire_message(WireMessage::Control(ControlMessage::LossReport {
                missing_frames: vec![2, 3],
            }))
            .await
            .unwrap();
        assert!(session.force_keyframe_flag.load(Ordering::SeqCst));
    }

    #[test]
    fn test_standin_native_injector_disables_live_os_posting() {
        let backends = [
            CaptureBackendType::WaylandPipeWire,
            CaptureBackendType::X11Fallback,
            CaptureBackendType::MacOsScreenCaptureKit,
            CaptureBackendType::WindowsDxgi,
        ];
        let event = InputEvent::MouseMove {
            monitor_id: 1,
            x: 100.0,
            y: 200.0,
            is_absolute: true,
        };
        for backend in backends {
            let injector = NativeInputInjector::new_standin(backend);
            assert!(
                !injector.is_live_injection_enabled(),
                "stand-in injector must disable live OS posting for {backend:?}"
            );
            assert!(
                injector.inject_input(&event).is_ok(),
                "stand-in inject_input should succeed for {backend:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_handle_handshake_accepts_only_client_hello() {
        let daemon = PerigeeHostDaemon::new(
            "test-host-daemon".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        let hello = |protocol_version: u32, supported_codecs: Vec<VideoCodec>| {
            HandshakeMessage::ClientHello {
                protocol_version,
                client_id: "viewer-client-01".to_string(),
                client_name: "COSMIC Viewer".to_string(),
                supported_codecs,
            }
        };

        let session_id = daemon
            .handle_handshake(hello(1, vec![VideoCodec::AV1, VideoCodec::H264]))
            .await
            .expect("a valid ClientHello is accepted");
        assert!(!session_id.is_empty());

        assert!(
            daemon
                .handle_handshake(hello(0, vec![VideoCodec::AV1]))
                .await
                .is_err()
        );
        assert!(daemon.handle_handshake(hello(1, vec![])).await.is_err());

        let not_hello = HandshakeMessage::AuthResponse {
            success: true,
            session_token: None,
            error_message: None,
        };
        assert!(daemon.handle_handshake(not_hello).await.is_err());
    }

    #[tokio::test]
    async fn test_daemon_session_lifecycle_and_audio_loopback() {
        let daemon = PerigeeHostDaemon::new(
            "lifecycle-host".to_string(),
            CaptureBackendType::WaylandPipeWire,
        );
        assert_eq!(daemon.active_session_count().await, 0);

        let hello = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "client-lifecycle-1".to_string(),
            client_name: "Linux Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };
        let session_id_1 = daemon.handle_handshake(hello).await.unwrap();
        let session_1 = daemon
            .provision_session(session_id_1.clone(), EncoderConfig::default())
            .await
            .expect("provision_session should succeed");
        let session_2 = daemon
            .provision_session("session-2".to_string(), EncoderConfig::default())
            .await
            .expect("provision_session should succeed");

        assert_eq!(daemon.active_session_count().await, 2);
        assert!(session_1.is_running());
        assert!(session_2.is_running());
        assert!(daemon.get_session(&session_id_1).await.is_some());

        // Start capture on session_1 and verify emitted frames contain valid video and zero unsolicited audio
        let (wire_tx, mut wire_rx) = mpsc::channel(32);
        session_1.run_capture_loop(wire_tx).await.unwrap();
        assert!(!session_1.audio_capturer.is_capturing());

        let mut saw_video = false;
        let mut saw_audio = false;
        let mut saw_channel = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(80);
        while let Ok(Some(msg)) = tokio::time::timeout_at(deadline, wire_rx.recv()).await {
            match msg {
                WireMessage::Video(v) => {
                    assert_eq!(v.width, STANDIN_FRAME_WIDTH);
                    assert_eq!(v.height, STANDIN_FRAME_HEIGHT);
                    assert_eq!(v.codec, VideoCodec::RawBgra);
                    assert_eq!(v.payload.len(), (v.stride as usize) * (v.height as usize));
                    saw_video = true;
                }
                WireMessage::Audio(_) => {
                    saw_audio = true;
                }
                WireMessage::Channel(_) => {
                    saw_channel = true;
                }
                _ => {}
            }
        }
        if !saw_video {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !saw_video {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "Timed out waiting for VideoFrameMessage"
                );
                let msg = tokio::time::timeout(remaining, wire_rx.recv())
                    .await
                    .expect("Timed out waiting for VideoFrameMessage")
                    .expect("wire_rx closed before yielding a frame");
                match msg {
                    WireMessage::Video(v) => {
                        assert_eq!(v.width, STANDIN_FRAME_WIDTH);
                        assert_eq!(v.height, STANDIN_FRAME_HEIGHT);
                        assert_eq!(v.codec, VideoCodec::RawBgra);
                        assert_eq!(v.payload.len(), (v.stride as usize) * (v.height as usize));
                        saw_video = true;
                    }
                    WireMessage::Audio(_) => {
                        saw_audio = true;
                    }
                    WireMessage::Channel(_) => {
                        saw_channel = true;
                    }
                    WireMessage::Topology(_) => {}
                    _ => {}
                }
            }
        }
        assert!(saw_video, "Capture loop should emit VideoFrameMessage");
        assert!(
            !saw_audio,
            "Capture loop must not emit unsolicited stand-in AudioFrameMessage"
        );
        assert!(
            !saw_channel,
            "Capture loop must not emit unsolicited clipboard messages on an empty in-memory clipboard"
        );

        // Terminate session_1 and verify it stops and is removed from active_sessions
        assert!(daemon.terminate_session(&session_id_1).await);
        assert!(!session_1.is_running());
        assert!(!session_1.audio_capturer.is_capturing());
        assert_eq!(daemon.active_session_count().await, 1);
        assert!(!daemon.terminate_session("non-existent-session").await);

        // Shutdown all remaining sessions
        daemon.shutdown_all_sessions().await;
        assert!(!session_2.is_running());
        assert_eq!(daemon.active_session_count().await, 0);
    }
}
