//! Minimal `wgpu` (`30.0.1`) + `winit` (`0.30.13`) bare viewer window for `perigee-client`.
//!
//! Presents incoming [`DecodedFrameSurface`] (`Rgba8`/`Bgra8`) frames on screen with
//! aspect-preserving letterboxing, window resize handling, and clean close/disconnect signaling.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use perigee_protocol::{
    ElementState as ProtocolElementState, InputEvent, KeyModifiers, MouseButtonCode, PixelFormat,
    WheelUnit,
};
use tokio::sync::mpsc::error::TryRecvError;
use tracing::{debug, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::render::{DecodedFrameSurface, WgpuRenderPipeline};

/// Minimum inner width in logical pixels enforced on the viewer window.
pub const MIN_VIEWER_WIDTH: u32 = 320;

/// Minimum inner height in logical pixels enforced on the viewer window.
pub const MIN_VIEWER_HEIGHT: u32 = 240;

/// Maximum number of characters retained from the caller-supplied base window title.
const MAX_TITLE_BASE_CHARS: usize = 120;

/// Frame-polling cadence while the window is idle with no OS events.
const FRAME_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Configuration for the bare `wgpu` + `winit` viewer window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerWindowConfig {
    /// Base title displayed in the window title bar.
    pub title: String,
    /// Initial inner window width in logical pixels.
    pub initial_width: u32,
    /// Initial inner window height in logical pixels.
    pub initial_height: u32,
}

impl Default for ViewerWindowConfig {
    fn default() -> Self {
        Self {
            title: "Perigee Viewer".to_string(),
            initial_width: 1280,
            initial_height: 720,
        }
    }
}

/// Letterboxed viewport rectangle in surface pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportRect {
    /// Horizontal offset from the left edge of the surface in pixels.
    pub x: f32,
    /// Vertical offset from the top edge of the surface in pixels.
    pub y: f32,
    /// Rendered viewport width in pixels.
    pub width: f32,
    /// Rendered viewport height in pixels.
    pub height: f32,
}

/// Computes an aspect-preserving, centered viewport rectangle for `frame_w x frame_h`
/// inside a `surface_w x surface_h` render target.
///
/// Returns a zeroed [`ViewportRect`] if any dimension is zero.
pub fn compute_letterbox_viewport(
    surface_w: u32,
    surface_h: u32,
    frame_w: u32,
    frame_h: u32,
) -> ViewportRect {
    if surface_w == 0 || surface_h == 0 || frame_w == 0 || frame_h == 0 {
        return ViewportRect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
    }

    let sw = f64::from(surface_w);
    let sh = f64::from(surface_h);
    let fw = f64::from(frame_w);
    let fh = f64::from(frame_h);

    let scale = (sw / fw).min(sh / fh);
    let sw_f32 = surface_w as f32;
    let sh_f32 = surface_h as f32;

    let width = ((fw * scale) as f32).clamp(0.0, sw_f32);
    let height = ((fh * scale) as f32).clamp(0.0, sh_f32);
    let mut x = ((sw_f32 - width) * 0.5).max(0.0);
    let mut y = ((sh_f32 - height) * 0.5).max(0.0);

    if x + width > sw_f32 {
        x = (sw_f32 - width).max(0.0);
    }
    if y + height > sh_f32 {
        y = (sh_f32 - height).max(0.0);
    }

    ViewportRect {
        x,
        y,
        width,
        height,
    }
}

/// Maps a pointer position in surface pixel coordinates into the remote frame's pixel
/// coordinates (`[0, frame_w - 1] x [0, frame_h - 1]`), inverting the letterbox viewport
/// computed by [`compute_letterbox_viewport`] and clamping points inside letterbox/pillarbox
/// bars to the frame edges.
///
/// Returns `None` if the viewport is degenerate (any zero dimension) or if either input
/// coordinate is non-finite.
pub fn map_surface_point_to_frame(
    surface_x: f64,
    surface_y: f64,
    surface_w: u32,
    surface_h: u32,
    frame_w: u32,
    frame_h: u32,
) -> Option<(f64, f64)> {
    let vp = compute_letterbox_viewport(surface_w, surface_h, frame_w, frame_h);
    if vp.width <= 0.0 || vp.height <= 0.0 || !surface_x.is_finite() || !surface_y.is_finite() {
        return None;
    }

    let norm_x = ((surface_x - f64::from(vp.x)) / f64::from(vp.width)).clamp(0.0, 1.0);
    let norm_y = ((surface_y - f64::from(vp.y)) / f64::from(vp.height)).clamp(0.0, 1.0);

    Some((
        norm_x * f64::from(frame_w.saturating_sub(1)),
        norm_y * f64::from(frame_h.saturating_sub(1)),
    ))
}

/// Returns `true` strictly when the viewer's local exit chord (`Ctrl+Alt+Shift+Q`) is pressed.
///
/// Bare `Escape` and `Ctrl+Q` return `false` so they are forwarded to the remote host.
fn is_viewer_exit_chord(
    physical_key: PhysicalKey,
    logical_key: &Key,
    modifiers: ModifiersState,
    state: ElementState,
) -> bool {
    if state != ElementState::Pressed {
        return false;
    }
    if !(modifiers.control_key() && modifiers.alt_key() && modifiers.shift_key()) {
        return false;
    }
    physical_key == PhysicalKey::Code(KeyCode::KeyQ)
        || matches!(logical_key, Key::Character(ch) if ch.eq_ignore_ascii_case("q"))
}

fn map_winit_element_state(state: ElementState) -> ProtocolElementState {
    match state {
        ElementState::Pressed => ProtocolElementState::Pressed,
        ElementState::Released => ProtocolElementState::Released,
    }
}

/// Translates a `winit` mouse button into the wire protocol [`MouseButtonCode`].
fn map_winit_mouse_button(button: MouseButton) -> MouseButtonCode {
    match button {
        MouseButton::Left => MouseButtonCode::Left,
        MouseButton::Right => MouseButtonCode::Right,
        MouseButton::Middle => MouseButtonCode::Middle,
        MouseButton::Back => MouseButtonCode::Back,
        MouseButton::Forward => MouseButtonCode::Forward,
        MouseButton::Other(n) => MouseButtonCode::Other(n),
    }
}

/// Translates a `winit` mouse wheel delta into [`InputEvent::MouseWheel`], returning `None`
/// for non-finite or zero deltas.
fn map_winit_mouse_wheel(delta: MouseScrollDelta) -> Option<InputEvent> {
    match delta {
        MouseScrollDelta::LineDelta(dx, dy) => {
            if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
                return None;
            }
            Some(InputEvent::MouseWheel {
                delta_x: dx,
                delta_y: dy,
                unit: WheelUnit::Line,
            })
        }
        MouseScrollDelta::PixelDelta(pos) => {
            if !pos.x.is_finite() || !pos.y.is_finite() || (pos.x == 0.0 && pos.y == 0.0) {
                return None;
            }
            let dx = pos.x as f32;
            let dy = pos.y as f32;
            if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
                return None;
            }
            Some(InputEvent::MouseWheel {
                delta_x: dx,
                delta_y: dy,
                unit: WheelUnit::Pixel,
            })
        }
    }
}

fn physical_key_to_evdev_scancode(physical_key: PhysicalKey) -> u32 {
    let PhysicalKey::Code(code) = physical_key else {
        return 0;
    };
    match code {
        KeyCode::Escape => 1,
        KeyCode::Digit1 => 2,
        KeyCode::Digit2 => 3,
        KeyCode::Digit3 => 4,
        KeyCode::Digit4 => 5,
        KeyCode::Digit5 => 6,
        KeyCode::Digit6 => 7,
        KeyCode::Digit7 => 8,
        KeyCode::Digit8 => 9,
        KeyCode::Digit9 => 10,
        KeyCode::Digit0 => 11,
        KeyCode::Minus => 12,
        KeyCode::Equal => 13,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::KeyQ => 16,
        KeyCode::KeyW => 17,
        KeyCode::KeyE => 18,
        KeyCode::KeyR => 19,
        KeyCode::KeyT => 20,
        KeyCode::KeyY => 21,
        KeyCode::KeyU => 22,
        KeyCode::KeyI => 23,
        KeyCode::KeyO => 24,
        KeyCode::KeyP => 25,
        KeyCode::BracketLeft => 26,
        KeyCode::BracketRight => 27,
        KeyCode::Enter => 28,
        KeyCode::ControlLeft => 29,
        KeyCode::KeyA => 30,
        KeyCode::KeyS => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyF => 33,
        KeyCode::KeyG => 34,
        KeyCode::KeyH => 35,
        KeyCode::KeyJ => 36,
        KeyCode::KeyK => 37,
        KeyCode::KeyL => 38,
        KeyCode::Semicolon => 39,
        KeyCode::Quote => 40,
        KeyCode::Backquote => 41,
        KeyCode::ShiftLeft => 42,
        KeyCode::Backslash => 43,
        KeyCode::KeyZ => 44,
        KeyCode::KeyX => 45,
        KeyCode::KeyC => 46,
        KeyCode::KeyV => 47,
        KeyCode::KeyB => 48,
        KeyCode::KeyN => 49,
        KeyCode::KeyM => 50,
        KeyCode::Comma => 51,
        KeyCode::Period => 52,
        KeyCode::Slash => 53,
        KeyCode::ShiftRight => 54,
        KeyCode::AltLeft => 56,
        KeyCode::Space => 57,
        KeyCode::CapsLock => 58,
        KeyCode::F1 => 59,
        KeyCode::F2 => 60,
        KeyCode::F3 => 61,
        KeyCode::F4 => 62,
        KeyCode::F5 => 63,
        KeyCode::F6 => 64,
        KeyCode::F7 => 65,
        KeyCode::F8 => 66,
        KeyCode::F9 => 67,
        KeyCode::F10 => 68,
        KeyCode::F11 => 87,
        KeyCode::F12 => 88,
        KeyCode::ControlRight => 97,
        KeyCode::AltRight => 100,
        KeyCode::Home => 102,
        KeyCode::ArrowUp => 103,
        KeyCode::PageUp => 104,
        KeyCode::ArrowLeft => 105,
        KeyCode::ArrowRight => 106,
        KeyCode::End => 107,
        KeyCode::ArrowDown => 108,
        KeyCode::PageDown => 109,
        KeyCode::Insert => 110,
        KeyCode::Delete => 111,
        KeyCode::SuperLeft => 125,
        KeyCode::SuperRight => 126,
        _ => 0,
    }
}

fn logical_key_to_code(logical_key: &Key) -> u32 {
    match logical_key {
        Key::Character(ch) => {
            let mut chars = ch.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => u32::from(c),
                _ => 0,
            }
        }
        Key::Named(named) => match named {
            NamedKey::Escape => 0x1b,
            NamedKey::Enter => 0xff0d,
            NamedKey::Tab => 0xff09,
            NamedKey::Backspace => 0xff08,
            NamedKey::Space => u32::from(b' '),
            NamedKey::Delete => 0xffff,
            NamedKey::Insert => 0xff63,
            NamedKey::Home => 0xff50,
            NamedKey::End => 0xff57,
            NamedKey::PageUp => 0xff55,
            NamedKey::PageDown => 0xff56,
            NamedKey::ArrowLeft => 0xff51,
            NamedKey::ArrowUp => 0xff52,
            NamedKey::ArrowRight => 0xff53,
            NamedKey::ArrowDown => 0xff54,
            NamedKey::F1 => 0xffbe,
            NamedKey::F2 => 0xffbf,
            NamedKey::F3 => 0xffc0,
            NamedKey::F4 => 0xffc1,
            NamedKey::F5 => 0xffc2,
            NamedKey::F6 => 0xffc3,
            NamedKey::F7 => 0xffc4,
            NamedKey::F8 => 0xffc5,
            NamedKey::F9 => 0xffc6,
            NamedKey::F10 => 0xffc7,
            NamedKey::F11 => 0xffc8,
            NamedKey::F12 => 0xffc9,
            NamedKey::CapsLock => 0xffe5,
            NamedKey::Shift => 0xffe1,
            NamedKey::Control => 0xffe3,
            NamedKey::Alt => 0xffe9,
            NamedKey::Super => 0xffeb,
            _ => 0,
        },
        _ => 0,
    }
}

/// Translates a `winit` keyboard event into [`InputEvent::KeyEvent`], returning `None` only
/// when neither a hardware `evdev` scancode nor a logical key code can be resolved.
fn map_winit_key_event(
    physical_key: PhysicalKey,
    logical_key: &Key,
    state: ElementState,
    modifiers: ModifiersState,
) -> Option<InputEvent> {
    let scancode = physical_key_to_evdev_scancode(physical_key);
    let key_code = logical_key_to_code(logical_key);
    if scancode == 0 && key_code == 0 {
        return None;
    }

    Some(InputEvent::KeyEvent {
        key_code,
        scancode,
        state: map_winit_element_state(state),
        modifiers: KeyModifiers {
            shift: modifiers.shift_key(),
            ctrl: modifiers.control_key(),
            alt: modifiers.alt_key(),
            logo: modifiers.super_key(),
        },
    })
}

/// Formats the viewer window title, truncating overly long base strings safely on
/// Unicode scalar boundaries and appending ` (WxH)` when a frame size is known.
pub fn format_window_title(base: &str, frame_size: Option<(u32, u32)>) -> String {
    let effective_base = if base.trim().is_empty() {
        "Perigee Viewer"
    } else {
        base
    };

    let truncated: String = if effective_base.chars().count() > MAX_TITLE_BASE_CHARS {
        let mut s: String = effective_base
            .chars()
            .take(MAX_TITLE_BASE_CHARS.saturating_sub(3))
            .collect();
        s.push_str("...");
        s
    } else {
        effective_base.to_string()
    };

    match frame_size {
        Some((w, h)) if w > 0 && h > 0 => format!("{truncated} ({w}x{h})"),
        _ => truncated,
    }
}

/// Recovery policy for non-presentable `wgpu` surface acquisition outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceRecoveryAction {
    /// Reconfigure the surface and immediately request another redraw so static streams stay fresh.
    ReconfigureAndRedraw,
    /// Skip this frame without requesting an extra redraw.
    Skip,
    /// Propagate a fatal surface validation error.
    Error,
}

/// Classifies a `wgpu` surface acquisition outcome into its recovery action.
fn classify_surface_recovery(outcome: &wgpu::CurrentSurfaceTexture) -> SurfaceRecoveryAction {
    match outcome {
        wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
            SurfaceRecoveryAction::ReconfigureAndRedraw
        }
        wgpu::CurrentSurfaceTexture::Timeout
        | wgpu::CurrentSurfaceTexture::Occluded
        | wgpu::CurrentSurfaceTexture::Success(_)
        | wgpu::CurrentSurfaceTexture::Suboptimal(_) => SurfaceRecoveryAction::Skip,
        wgpu::CurrentSurfaceTexture::Validation => SurfaceRecoveryAction::Error,
    }
}

/// Minimal thread-parking waker used to drive `wgpu` adapter/device futures synchronously
/// without requiring or conflicting with a Tokio runtime on the UI thread.
struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on_future<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);

    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

struct UploadedFrameTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    format: PixelFormat,
}

struct GpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    render_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    frame_texture: Option<UploadedFrameTexture>,
}

impl GpuState {
    fn new(window: Arc<Window>) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(Arc::clone(&window))
            .context("Failed to create wgpu surface for viewer window")?;

        let adapter = block_on_future(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("Failed to find a compatible GPU adapter for viewer window")?;

        let (device, queue) = block_on_future(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("perigee_viewer_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .context("Failed to create wgpu device for viewer window")?;

        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let caps = surface.get_capabilities(&adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow!("wgpu surface reported no supported texture formats"))?;

        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };

        let alpha_mode = caps
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);

        let mut surface_config = surface
            .get_default_config(&adapter, width, height)
            .ok_or_else(|| anyhow!("wgpu surface is not compatible with selected GPU adapter"))?;
        surface_config.format = surface_format;
        surface_config.present_mode = present_mode;
        surface_config.desired_maximum_frame_latency = 2;
        surface_config.alpha_mode = alpha_mode;
        surface.configure(&device, &surface_config);

        let shader_desc = WgpuRenderPipeline::validate_default_shader()
            .context("Built-in VIDEO_SURFACE_SHADER_WGSL validation failed")?;
        let shader = device.create_shader_module(shader_desc);

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("perigee_frame_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("perigee_frame_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("perigee_viewer_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("perigee_viewer_render_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            window,
            surface,
            device,
            queue,
            surface_config,
            render_pipeline,
            bind_group_layout,
            sampler,
            frame_texture: None,
        })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(&self.device, &self.surface_config);
    }

    fn upload_frame(&mut self, frame: &DecodedFrameSurface, base_title: &str) -> Result<()> {
        if !matches!(frame.format, PixelFormat::Rgba8 | PixelFormat::Bgra8) {
            warn!(
                format = ?frame.format,
                "Viewer window only supports Rgba8/Bgra8 frames; skipping unsupported frame"
            );
            return Ok(());
        }

        let layout = frame.validate()?;
        let Some(plane) = layout.planes.first() else {
            return Ok(());
        };

        let needs_recreate = match self.frame_texture {
            Some(ref existing) => {
                existing.width != frame.width
                    || existing.height != frame.height
                    || existing.format != frame.format
            }
            None => true,
        };

        if needs_recreate {
            let desc =
                WgpuRenderPipeline::texture_descriptor(plane, Some("perigee_viewer_frame_texture"));
            let texture = self.device.create_texture(&desc);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("perigee_viewer_frame_bind_group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.frame_texture = Some(UploadedFrameTexture {
                texture,
                bind_group,
                width: frame.width,
                height: frame.height,
                format: frame.format,
            });
            self.window.set_title(&format_window_title(
                base_title,
                Some((frame.width, frame.height)),
            ));
        }

        if let Some(ref uploaded) = self.frame_texture {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &uploaded.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &frame.data[..plane.unpadded_byte_size],
                plane.texel_copy_buffer_layout(false),
                plane.extent_3d(),
            );
        }

        Ok(())
    }

    fn render(&mut self) -> Result<()> {
        if self.surface_config.width == 0 || self.surface_config.height == 0 {
            return Ok(());
        }

        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            other => match classify_surface_recovery(&other) {
                SurfaceRecoveryAction::ReconfigureAndRedraw => {
                    self.surface.configure(&self.device, &self.surface_config);
                    self.window.request_redraw();
                    return Ok(());
                }
                SurfaceRecoveryAction::Skip => {
                    return Ok(());
                }
                SurfaceRecoveryAction::Error => {
                    return Err(anyhow!(
                        "wgpu surface validation error while acquiring frame"
                    ));
                }
            },
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("perigee_viewer_render_encoder"),
            });

        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("perigee_viewer_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            if let Some(ref uploaded) = self.frame_texture {
                let vp = compute_letterbox_viewport(
                    self.surface_config.width,
                    self.surface_config.height,
                    uploaded.width,
                    uploaded.height,
                );
                if vp.width > 0.0 && vp.height > 0.0 {
                    render_pass.set_viewport(vp.x, vp.y, vp.width, vp.height, 0.0, 1.0);
                    render_pass.set_pipeline(&self.render_pipeline);
                    render_pass.set_bind_group(0, &uploaded.bind_group, &[]);
                    render_pass.draw(0..3, 0..1);
                }
            }
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        self.window.pre_present_notify();
        self.queue.present(output);
        Ok(())
    }
}

struct ViewerApp {
    config: ViewerWindowConfig,
    frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>,
    input_tx: tokio::sync::mpsc::Sender<InputEvent>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    gpu: Option<GpuState>,
    pending_frame: Option<DecodedFrameSurface>,
    last_frame_size: Option<(u32, u32)>,
    last_pointer_pos: Option<(f64, f64)>,
    modifiers: ModifiersState,
    disconnected: bool,
    fatal_error: Option<anyhow::Error>,
}

impl ViewerApp {
    fn signal_shutdown_and_exit(&self, event_loop: &ActiveEventLoop) {
        let _ = self.shutdown_tx.send(true);
        event_loop.exit();
    }

    fn drain_latest_frame(&mut self) -> bool {
        let mut latest: Option<DecodedFrameSurface> = None;
        loop {
            match self.frame_rx.try_recv() {
                Ok(frame) => {
                    latest = Some(frame);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.disconnected = true;
                    break;
                }
            }
        }

        let Some(frame) = latest else {
            return false;
        };

        self.last_frame_size = Some((frame.width, frame.height));

        if let Some(ref mut gpu) = self.gpu {
            if let Err(err) = gpu.upload_frame(&frame, &self.config.title) {
                warn!(error = %err, "Failed to upload decoded frame to viewer texture");
                return false;
            }
            true
        } else {
            self.pending_frame = Some(frame);
            false
        }
    }
}

impl ApplicationHandler for ViewerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }

        let initial_w = self.config.initial_width.max(MIN_VIEWER_WIDTH);
        let initial_h = self.config.initial_height.max(MIN_VIEWER_HEIGHT);
        let attrs = Window::default_attributes()
            .with_title(format_window_title(&self.config.title, None))
            .with_inner_size(LogicalSize::new(initial_w, initial_h))
            .with_min_inner_size(LogicalSize::new(MIN_VIEWER_WIDTH, MIN_VIEWER_HEIGHT));

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.fatal_error = Some(anyhow!("Failed to create viewer window: {err}"));
                self.signal_shutdown_and_exit(event_loop);
                return;
            }
        };

        match GpuState::new(Arc::clone(&window)) {
            Ok(mut gpu) => {
                if let Some(frame) = self.pending_frame.take() {
                    self.last_frame_size = Some((frame.width, frame.height));
                    if let Err(err) = gpu.upload_frame(&frame, &self.config.title) {
                        warn!(error = %err, "Failed to upload initial pending frame");
                    }
                }
                gpu.window.request_redraw();
                self.gpu = Some(gpu);
            }
            Err(err) => {
                self.fatal_error = Some(err);
                self.signal_shutdown_and_exit(event_loop);
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                debug!("Viewer window close requested");
                self.signal_shutdown_and_exit(event_loop);
            }
            WindowEvent::Resized(new_size) => {
                if new_size.width == 0 || new_size.height == 0 {
                    return;
                }
                if let Some(ref mut gpu) = self.gpu {
                    gpu.resize(new_size.width, new_size.height);
                    gpu.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(new_mods) => {
                self.modifiers = new_mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let (Some(gpu), Some((frame_w, frame_h))) =
                    (self.gpu.as_ref(), self.last_frame_size)
                    && let Some((fx, fy)) = map_surface_point_to_frame(
                        position.x,
                        position.y,
                        gpu.surface_config.width,
                        gpu.surface_config.height,
                        frame_w,
                        frame_h,
                    )
                {
                    self.last_pointer_pos = Some((fx, fy));
                    let _ = self.input_tx.try_send(InputEvent::MouseMove {
                        monitor_id: 0,
                        x: fx,
                        y: fy,
                        is_absolute: true,
                    });
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = self.last_pointer_pos.unwrap_or((0.0, 0.0));
                let _ = self.input_tx.try_send(InputEvent::MouseButton {
                    button: map_winit_mouse_button(button),
                    state: map_winit_element_state(state),
                    x,
                    y,
                });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(ev) = map_winit_mouse_wheel(delta) {
                    let _ = self.input_tx.try_send(ev);
                }
            }
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                if is_viewer_exit_chord(
                    key_event.physical_key,
                    &key_event.logical_key,
                    self.modifiers,
                    key_event.state,
                ) {
                    debug!("Viewer window exit shortcut triggered");
                    self.signal_shutdown_and_exit(event_loop);
                } else if let Some(ev) = map_winit_key_event(
                    key_event.physical_key,
                    &key_event.logical_key,
                    key_event.state,
                    self.modifiers,
                ) {
                    let _ = self.input_tx.try_send(ev);
                }
            }
            WindowEvent::RedrawRequested => {
                let _ = self.drain_latest_frame();
                if self.disconnected {
                    debug!("Viewer frame channel disconnected; closing window");
                    self.signal_shutdown_and_exit(event_loop);
                    return;
                }
                if let Some(ref mut gpu) = self.gpu
                    && let Err(err) = gpu.render()
                {
                    self.fatal_error = Some(err);
                    self.signal_shutdown_and_exit(event_loop);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let got_frame = self.drain_latest_frame();
        if self.disconnected {
            debug!("Viewer frame channel disconnected; closing window");
            self.signal_shutdown_and_exit(event_loop);
            return;
        }
        if got_frame && let Some(ref gpu) = self.gpu {
            gpu.window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + FRAME_POLL_INTERVAL));
    }
}

/// Runs the bare `wgpu` + `winit` viewer window on the calling thread until the user closes it,
/// presses `Ctrl+Alt+Shift+Q`, or `frame_rx` disconnects.
pub fn run_viewer_window(
    config: ViewerWindowConfig,
    frame_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>,
    input_tx: tokio::sync::mpsc::Sender<InputEvent>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
) -> Result<()> {
    let event_loop = EventLoop::new().context("Failed to create winit event loop")?;
    event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + FRAME_POLL_INTERVAL));

    let mut app = ViewerApp {
        config,
        frame_rx,
        input_tx,
        shutdown_tx: shutdown_tx.clone(),
        gpu: None,
        pending_frame: None,
        last_frame_size: None,
        last_pointer_pos: None,
        modifiers: ModifiersState::empty(),
        disconnected: false,
        fatal_error: None,
    };

    let run_result = event_loop
        .run_app(&mut app)
        .context("winit event loop exited with error");
    let _ = shutdown_tx.send(true);

    if let Some(err) = app.fatal_error {
        return Err(err);
    }
    run_result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_viewport_valid(vp: ViewportRect, surface_w: u32, surface_h: u32) {
        assert!(vp.x.is_finite() && vp.y.is_finite());
        assert!(vp.width.is_finite() && vp.height.is_finite());
        assert!(vp.x >= 0.0, "x must be non-negative: {}", vp.x);
        assert!(vp.y >= 0.0, "y must be non-negative: {}", vp.y);
        assert!(vp.width >= 0.0, "width must be non-negative: {}", vp.width);
        assert!(
            vp.height >= 0.0,
            "height must be non-negative: {}",
            vp.height
        );
        assert!(
            vp.width <= surface_w as f32,
            "width {} exceeds surface {}",
            vp.width,
            surface_w
        );
        assert!(
            vp.height <= surface_h as f32,
            "height {} exceeds surface {}",
            vp.height,
            surface_h
        );
        assert!(
            vp.x + vp.width <= surface_w as f32 + 1e-4,
            "x + width ({}) exceeds surface {}",
            vp.x + vp.width,
            surface_w
        );
        assert!(
            vp.y + vp.height <= surface_h as f32 + 1e-4,
            "y + height ({}) exceeds surface {}",
            vp.y + vp.height,
            surface_h
        );
    }

    #[test]
    fn test_compute_letterbox_viewport_narrow_and_ultrawide() {
        // Narrowest supported window (320x240) displaying a 5120x1440 ultrawide frame.
        let ultrawide = compute_letterbox_viewport(MIN_VIEWER_WIDTH, MIN_VIEWER_HEIGHT, 5120, 1440);
        assert_viewport_valid(ultrawide, MIN_VIEWER_WIDTH, MIN_VIEWER_HEIGHT);
        assert!((ultrawide.width - 320.0).abs() < 1e-4);
        assert!((ultrawide.height - 90.0).abs() < 1e-4);
        assert!((ultrawide.x - 0.0).abs() < 1e-4);
        assert!((ultrawide.y - 75.0).abs() < 1e-4);
        let expected_aspect = 5120.0_f32 / 1440.0_f32;
        assert!(((ultrawide.width / ultrawide.height) - expected_aspect).abs() < 1e-4);

        // 16:9 surface (1280x720) displaying a 16:9 frame (1920x1080) -> fills cleanly.
        let hd = compute_letterbox_viewport(1280, 720, 1920, 1080);
        assert_viewport_valid(hd, 1280, 720);
        assert!((hd.width - 1280.0).abs() < 1e-4);
        assert!((hd.height - 720.0).abs() < 1e-4);
        assert!((hd.x - 0.0).abs() < 1e-4);
        assert!((hd.y - 0.0).abs() < 1e-4);

        // Landscape surface (800x600) displaying a portrait frame (600x800) -> pillarboxed.
        let portrait = compute_letterbox_viewport(800, 600, 600, 800);
        assert_viewport_valid(portrait, 800, 600);
        assert!((portrait.width - 450.0).abs() < 1e-4);
        assert!((portrait.height - 600.0).abs() < 1e-4);
        assert!((portrait.x - 175.0).abs() < 1e-4);
        assert!((portrait.y - 0.0).abs() < 1e-4);
        assert!(((portrait.width / portrait.height) - (600.0_f32 / 800.0_f32)).abs() < 1e-4);

        // Zero dimensions -> zero rect, no NaN/inf, no panic.
        for (sw, sh, fw, fh) in [(0, 0, 1920, 1080), (1280, 720, 0, 0), (0, 0, 0, 0)] {
            let zero = compute_letterbox_viewport(sw, sh, fw, fh);
            assert_viewport_valid(zero, sw, sh);
            assert_eq!(zero.x, 0.0);
            assert_eq!(zero.y, 0.0);
            assert_eq!(zero.width, 0.0);
            assert_eq!(zero.height, 0.0);
        }
    }

    #[test]
    fn test_format_window_title_truncates_long_text() {
        let long_host = "example.com.".repeat(20); // 240 chars (> 200)
        assert!(long_host.len() >= 200);

        let formatted = format_window_title(&long_host, Some((1920, 1080)));
        assert!(
            formatted.ends_with(" (1920x1080)"),
            "expected resolution suffix, got: {formatted}"
        );
        assert!(
            formatted.chars().count() <= MAX_TITLE_BASE_CHARS + " (1920x1080)".len(),
            "title should be bounded, got {} chars",
            formatted.chars().count()
        );
        assert!(
            formatted.contains("... (1920x1080)"),
            "expected truncation ellipsis before suffix, got: {formatted}"
        );

        let default_cfg = ViewerWindowConfig::default();
        assert_eq!(default_cfg.title, "Perigee Viewer");
        assert_eq!(default_cfg.initial_width, 1280);
        assert_eq!(default_cfg.initial_height, 720);
        assert_eq!(
            format_window_title(&default_cfg.title, None),
            "Perigee Viewer"
        );
    }

    #[test]
    fn test_surface_recovery_requests_redraw_only_on_lost_or_outdated() {
        assert_eq!(
            classify_surface_recovery(&wgpu::CurrentSurfaceTexture::Lost),
            SurfaceRecoveryAction::ReconfigureAndRedraw
        );
        assert_eq!(
            classify_surface_recovery(&wgpu::CurrentSurfaceTexture::Outdated),
            SurfaceRecoveryAction::ReconfigureAndRedraw
        );
        assert_eq!(
            classify_surface_recovery(&wgpu::CurrentSurfaceTexture::Timeout),
            SurfaceRecoveryAction::Skip
        );
        assert_eq!(
            classify_surface_recovery(&wgpu::CurrentSurfaceTexture::Occluded),
            SurfaceRecoveryAction::Skip
        );
        assert_eq!(
            classify_surface_recovery(&wgpu::CurrentSurfaceTexture::Validation),
            SurfaceRecoveryAction::Error
        );
    }

    #[test]
    fn test_map_surface_point_to_frame_inverts_letterbox_and_clamps() {
        // Narrowest supported window (320x240) displaying a 5120x1440 ultrawide frame:
        // letterbox viewport is x=0, y=75, width=320, height=90.
        let top_bar = map_surface_point_to_frame(
            160.0,
            10.0,
            MIN_VIEWER_WIDTH,
            MIN_VIEWER_HEIGHT,
            5120,
            1440,
        )
        .expect("top bar should map with clamping");
        assert!((top_bar.0 - 2559.5).abs() < 1e-6);
        assert_eq!(top_bar.1, 0.0);

        let bottom_bar = map_surface_point_to_frame(
            160.0,
            230.0,
            MIN_VIEWER_WIDTH,
            MIN_VIEWER_HEIGHT,
            5120,
            1440,
        )
        .expect("bottom bar should map with clamping");
        assert!((bottom_bar.0 - 2559.5).abs() < 1e-6);
        assert_eq!(bottom_bar.1, 1439.0);

        let center = map_surface_point_to_frame(
            160.0,
            120.0,
            MIN_VIEWER_WIDTH,
            MIN_VIEWER_HEIGHT,
            5120,
            1440,
        )
        .expect("center should map to frame midpoint");
        assert!((center.0 - 2559.5).abs() < 1e-6);
        assert!((center.1 - 719.5).abs() < 1e-6);

        // Landscape surface (800x600) displaying a portrait frame (600x800):
        // pillarbox viewport is x=175, y=0, width=450, height=600.
        let left_bar =
            map_surface_point_to_frame(50.0, 300.0, 800, 600, 600, 800).expect("left bar clamps");
        assert_eq!(left_bar.0, 0.0);
        assert!((left_bar.1 - 399.5).abs() < 1e-6);

        let right_bar =
            map_surface_point_to_frame(750.0, 300.0, 800, 600, 600, 800).expect("right bar clamps");
        assert_eq!(right_bar.0, 599.0);
        assert!((right_bar.1 - 399.5).abs() < 1e-6);

        // Zero dimensions -> None.
        for (sw, sh, fw, fh) in [
            (0, 240, 1920, 1080),
            (320, 0, 1920, 1080),
            (320, 240, 0, 1080),
        ] {
            assert_eq!(map_surface_point_to_frame(10.0, 10.0, sw, sh, fw, fh), None);
        }

        // NaN and infinity -> None.
        assert_eq!(
            map_surface_point_to_frame(f64::NAN, 100.0, 800, 600, 1920, 1080),
            None
        );
        assert_eq!(
            map_surface_point_to_frame(100.0, f64::INFINITY, 800, 600, 1920, 1080),
            None
        );
        assert_eq!(
            map_surface_point_to_frame(f64::NEG_INFINITY, 100.0, 800, 600, 1920, 1080),
            None
        );
    }

    #[test]
    fn test_viewer_exit_chord_and_keyboard_translation() {
        let ctrl = ModifiersState::CONTROL;
        let ctrl_alt = ModifiersState::CONTROL | ModifiersState::ALT;
        let ctrl_alt_shift = ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SHIFT;

        // Bare Escape, Ctrl+Q, Ctrl+Alt+Q, and Released Ctrl+Alt+Shift+Q must NOT trigger exit.
        assert!(!is_viewer_exit_chord(
            PhysicalKey::Code(KeyCode::Escape),
            &Key::Named(NamedKey::Escape),
            ModifiersState::empty(),
            ElementState::Pressed,
        ));
        assert!(!is_viewer_exit_chord(
            PhysicalKey::Code(KeyCode::KeyQ),
            &Key::Character("q".into()),
            ctrl,
            ElementState::Pressed,
        ));
        assert!(!is_viewer_exit_chord(
            PhysicalKey::Code(KeyCode::KeyQ),
            &Key::Character("q".into()),
            ctrl_alt,
            ElementState::Pressed,
        ));
        assert!(!is_viewer_exit_chord(
            PhysicalKey::Code(KeyCode::KeyQ),
            &Key::Character("Q".into()),
            ctrl_alt_shift,
            ElementState::Released,
        ));

        // Pressed Ctrl+Alt+Shift+Q triggers exit.
        assert!(is_viewer_exit_chord(
            PhysicalKey::Code(KeyCode::KeyQ),
            &Key::Character("Q".into()),
            ctrl_alt_shift,
            ElementState::Pressed,
        ));

        // Keyboard translation on both Pressed and Released.
        for (winit_state, proto_state) in [
            (ElementState::Pressed, ProtocolElementState::Pressed),
            (ElementState::Released, ProtocolElementState::Released),
        ] {
            let esc = map_winit_key_event(
                PhysicalKey::Code(KeyCode::Escape),
                &Key::Named(NamedKey::Escape),
                winit_state,
                ModifiersState::empty(),
            );
            assert_eq!(
                esc,
                Some(InputEvent::KeyEvent {
                    key_code: 0x1b,
                    scancode: 1,
                    state: proto_state,
                    modifiers: KeyModifiers::default(),
                })
            );

            let ctrl_q = map_winit_key_event(
                PhysicalKey::Code(KeyCode::KeyQ),
                &Key::Character("q".into()),
                winit_state,
                ctrl,
            );
            assert_eq!(
                ctrl_q,
                Some(InputEvent::KeyEvent {
                    key_code: u32::from('q'),
                    scancode: 16,
                    state: proto_state,
                    modifiers: KeyModifiers {
                        shift: false,
                        ctrl: true,
                        alt: false,
                        logo: false,
                    },
                })
            );

            let enter = map_winit_key_event(
                PhysicalKey::Code(KeyCode::Enter),
                &Key::Named(NamedKey::Enter),
                winit_state,
                ModifiersState::empty(),
            );
            assert_eq!(
                enter,
                Some(InputEvent::KeyEvent {
                    key_code: 0xff0d,
                    scancode: 28,
                    state: proto_state,
                    modifiers: KeyModifiers::default(),
                })
            );

            let arrow_up = map_winit_key_event(
                PhysicalKey::Code(KeyCode::ArrowUp),
                &Key::Named(NamedKey::ArrowUp),
                winit_state,
                ModifiersState::empty(),
            );
            assert_eq!(
                arrow_up,
                Some(InputEvent::KeyEvent {
                    key_code: 0xff52,
                    scancode: 103,
                    state: proto_state,
                    modifiers: KeyModifiers::default(),
                })
            );
        }
    }

    #[test]
    fn test_viewer_mouse_button_and_wheel_translation() {
        assert_eq!(
            map_winit_mouse_button(MouseButton::Left),
            MouseButtonCode::Left
        );
        assert_eq!(
            map_winit_mouse_button(MouseButton::Right),
            MouseButtonCode::Right
        );
        assert_eq!(
            map_winit_mouse_button(MouseButton::Middle),
            MouseButtonCode::Middle
        );
        assert_eq!(
            map_winit_mouse_button(MouseButton::Back),
            MouseButtonCode::Back
        );
        assert_eq!(
            map_winit_mouse_button(MouseButton::Forward),
            MouseButtonCode::Forward
        );
        assert_eq!(
            map_winit_mouse_button(MouseButton::Other(7)),
            MouseButtonCode::Other(7)
        );

        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::LineDelta(1.5, -2.0)),
            Some(InputEvent::MouseWheel {
                delta_x: 1.5,
                delta_y: -2.0,
                unit: WheelUnit::Line,
            })
        );
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::PixelDelta(
                winit::dpi::PhysicalPosition::new(12.0, -30.0)
            )),
            Some(InputEvent::MouseWheel {
                delta_x: 12.0,
                delta_y: -30.0,
                unit: WheelUnit::Pixel,
            })
        );

        // Zero deltas -> None.
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::LineDelta(0.0, 0.0)),
            None
        );
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::PixelDelta(
                winit::dpi::PhysicalPosition::new(0.0, 0.0)
            )),
            None
        );

        // Non-finite deltas -> None.
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::LineDelta(f32::NAN, 1.0)),
            None
        );
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::LineDelta(0.0, f32::INFINITY)),
            None
        );
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::PixelDelta(
                winit::dpi::PhysicalPosition::new(f64::NAN, 5.0)
            )),
            None
        );
        assert_eq!(
            map_winit_mouse_wheel(MouseScrollDelta::PixelDelta(
                winit::dpi::PhysicalPosition::new(0.0, f64::NEG_INFINITY)
            )),
            None
        );
    }
}
