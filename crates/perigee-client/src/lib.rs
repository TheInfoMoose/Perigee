//! `perigee-client`: Remote Viewer Session Pipeline Crate.
//!
//! Coordinates frontend-agnostic connection establishment and bounded exponential-backoff
//! auto-reconnect (`connect`), QUIC stream demuxing and bidirectional clipboard forwarding
//! (`bridge`, `session`), GStreamer AV1 video decoding (`decode`, `vaav1dec` hardware VA-API with
//! `av1dec` software fallback on Linux), interactive `wgpu` + `winit` viewport presentation
//! (`window`), shared WGSL/texture layout helpers (`render`), input event forwarding, and
//! sequence-loss feedback (`LossReport`, `FrameAck`). Audio playback (`audio`) remains an
//! in-memory stand-in pending OS audio output support.

pub mod audio;
pub mod bridge;
pub mod connect;
pub mod decode;
pub mod decode_mf;
pub mod render;
pub mod session;
pub mod window;

pub use audio::*;
pub use bridge::*;
pub use connect::*;
pub use decode::*;
pub use decode_mf::{
    MediaFoundationVideoDecoder, MfDecoderBackendKind, MfDecoderCandidate,
    available_mf_decoder_codecs, nv12_to_bgra8, select_mf_decoder_candidate,
};
pub use render::*;
pub use session::*;
pub use window::{
    MIN_VIEWER_HEIGHT, MIN_VIEWER_WIDTH, RESIZE_REQUEST_DEBOUNCE, ViewerConnectionState,
    ViewerEventLoop, ViewerResizeCommand, ViewerScalingMode, ViewerSessionChannels,
    ViewerTelemetry, ViewerWindowConfig, ViewportRect, compute_letterbox_viewport,
    format_window_title, format_window_title_with_state, map_surface_point_to_frame,
    run_viewer_window, run_viewer_window_with_channels, run_viewer_window_with_status,
};
