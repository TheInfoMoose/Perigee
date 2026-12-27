//! Video encoder trait and implementations (`RawVideoEncoder`, `GstreamerVideoEncoder`,
//! `GstreamerAv1Encoder`, `MediaFoundationVideoEncoder`).

use anyhow::{Result, anyhow, bail};

use perigee_protocol::{PixelFormat, VideoCodec, VideoFrameMessage};

use crate::CapturedFrame;
#[cfg(target_os = "linux")]
pub use crate::encoder_gst::{GstreamerAv1Encoder, GstreamerVideoEncoder};

/// Video Encoder Configuration
#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub target_bitrate_kbps: u32,
    pub enable_hardware_accel: bool,
    pub keyframe_interval: u32,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            codec: VideoCodec::AV1,
            width: 2560,
            height: 1440,
            target_fps: 60,
            target_bitrate_kbps: 15_000,
            enable_hardware_accel: true,
            keyframe_interval: 60,
        }
    }
}

/// Trait for video frame encoders (`RawVideoEncoder` and `GstreamerAv1Encoder`).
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

/// Largest payload [`RawVideoEncoder`] sends per frame (4 MiB, a quarter of `MAX_WIRE_FRAME_BYTES`).
pub const RAW_FRAME_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Packs a 4-byte-per-pixel frame into `width * 4`-byte rows and, when that exceeds
/// `max_bytes`, keeps every n-th pixel of every n-th row for the smallest whole `n` that fits.
pub fn fit_raw_frame(frame: &CapturedFrame, max_bytes: usize) -> Result<CapturedFrame> {
    if !matches!(frame.pixel_format, PixelFormat::Bgra8 | PixelFormat::Rgba8) {
        bail!(
            "raw frames must be Bgra8 or Rgba8, not {:?}",
            frame.pixel_format
        );
    }
    if max_bytes < 4 {
        bail!("a {max_bytes}-byte budget cannot hold one pixel");
    }
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = frame.stride as usize;
    if width == 0
        || height == 0
        || stride < width * 4
        || frame.data.len() < stride * (height - 1) + width * 4
    {
        bail!(
            "raw frame {}x{} at stride {} does not match its {} data bytes",
            frame.width,
            frame.height,
            frame.stride,
            frame.data.len()
        );
    }
    let mut step = 1usize;
    while (width / step).max(1) * (height / step).max(1) * 4 > max_bytes {
        step += 1;
    }
    let out_width = (width / step).max(1);
    let out_height = (height / step).max(1);
    let mut data = Vec::with_capacity(out_width * out_height * 4);
    for row in 0..out_height {
        let line = &frame.data[row * step * stride..];
        for col in 0..out_width {
            let at = col * step * 4;
            data.extend_from_slice(&line[at..at + 4]);
        }
    }
    Ok(CapturedFrame {
        frame_index: frame.frame_index,
        timestamp_us: frame.timestamp_us,
        display_id: frame.display_id,
        width: out_width as u32,
        height: out_height as u32,
        stride: (out_width * 4) as u32,
        pixel_format: frame.pixel_format,
        data,
        is_dmabuf_or_metal_handle: false,
    })
}

/// Converts a `Bgra8` or `Rgba8` [`CapturedFrame`] (respecting `frame.stride`) into a tightly
/// packed BT.601 studio-range `NV12` buffer (`width * height` Y plane followed by
/// `width * height / 2` interleaved UV plane).
///
/// Valid `PixelFormat::NV12` frames are packed cleanly into a contiguous `NV12` buffer.
/// Zero, odd, undersized, or unsupported frames are rejected with a descriptive error.
pub fn bgra_or_rgba_to_nv12(frame: &CapturedFrame) -> Result<Vec<u8>> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = frame.stride as usize;

    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        bail!(
            "NV12 conversion requires even non-zero dimensions >= 2x2, got {}x{}",
            frame.width,
            frame.height
        );
    }

    let y_len = width.checked_mul(height).ok_or_else(|| {
        anyhow!(
            "frame dimensions {}x{} overflow Y plane size",
            frame.width,
            frame.height
        )
    })?;
    let uv_rows = height / 2;
    let uv_len = width.checked_mul(uv_rows).ok_or_else(|| {
        anyhow!(
            "frame dimensions {}x{} overflow UV plane size",
            frame.width,
            frame.height
        )
    })?;
    let out_len = y_len.checked_add(uv_len).ok_or_else(|| {
        anyhow!(
            "frame dimensions {}x{} overflow NV12 buffer size",
            frame.width,
            frame.height
        )
    })?;

    match frame.pixel_format {
        PixelFormat::NV12 => {
            if stride < width {
                bail!(
                    "NV12 frame stride {} is smaller than width ({width})",
                    frame.stride
                );
            }
            let total_rows = height + uv_rows;
            let required_bytes = stride
                .checked_mul(total_rows - 1)
                .and_then(|v| v.checked_add(width))
                .ok_or_else(|| {
                    anyhow!(
                        "NV12 frame {}x{} stride {} overflows buffer bounds",
                        frame.width,
                        frame.height,
                        frame.stride
                    )
                })?;
            if frame.data.len() < required_bytes {
                bail!(
                    "NV12 frame data length {} is smaller than required {} bytes for {}x{} stride {}",
                    frame.data.len(),
                    required_bytes,
                    frame.width,
                    frame.height,
                    frame.stride
                );
            }
            if stride == width {
                return Ok(frame.data[..out_len].to_vec());
            }
            let mut out = Vec::with_capacity(out_len);
            for row in 0..total_rows {
                let start = row * stride;
                out.extend_from_slice(&frame.data[start..start + width]);
            }
            Ok(out)
        }
        PixelFormat::Bgra8 | PixelFormat::Rgba8 => {
            let row_bytes = width
                .checked_mul(4)
                .ok_or_else(|| anyhow!("frame width {} overflows byte stride", frame.width))?;
            if stride < row_bytes {
                bail!(
                    "frame stride {} is smaller than width * 4 ({row_bytes})",
                    frame.stride
                );
            }
            let required_bytes = stride
                .checked_mul(height - 1)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or_else(|| {
                    anyhow!(
                        "frame {}x{} stride {} overflows buffer bounds",
                        frame.width,
                        frame.height,
                        frame.stride
                    )
                })?;
            if frame.data.len() < required_bytes {
                bail!(
                    "frame data length {} is smaller than required {} bytes for {}x{} stride {}",
                    frame.data.len(),
                    required_bytes,
                    frame.width,
                    frame.height,
                    frame.stride
                );
            }

            let is_bgra = matches!(frame.pixel_format, PixelFormat::Bgra8);
            let mut out = vec![0u8; out_len];
            let (y_plane, uv_plane) = out.split_at_mut(y_len);

            // BT.601 studio-range integer conversion (Y in 16..=235, U/V in 16..=240).
            for by in 0..uv_rows {
                let row0 = &frame.data[(by * 2) * stride..];
                let row1 = &frame.data[(by * 2 + 1) * stride..];
                let (y_row0, y_row1) =
                    y_plane[(by * 2) * width..(by * 2 + 2) * width].split_at_mut(width);
                let uv_row = &mut uv_plane[by * width..(by + 1) * width];

                for bx in 0..(width / 2) {
                    let x0 = bx * 2;
                    let x1 = x0 + 1;
                    let o0 = x0 * 4;
                    let o1 = x1 * 4;

                    let (r00, g00, b00) = unpack_rgb(&row0[o0..o0 + 4], is_bgra);
                    let (r01, g01, b01) = unpack_rgb(&row0[o1..o1 + 4], is_bgra);
                    let (r10, g10, b10) = unpack_rgb(&row1[o0..o0 + 4], is_bgra);
                    let (r11, g11, b11) = unpack_rgb(&row1[o1..o1 + 4], is_bgra);

                    y_row0[x0] = rgb_to_y_bt601(r00, g00, b00);
                    y_row0[x1] = rgb_to_y_bt601(r01, g01, b01);
                    y_row1[x0] = rgb_to_y_bt601(r10, g10, b10);
                    y_row1[x1] = rgb_to_y_bt601(r11, g11, b11);

                    let r_avg = (r00 + r01 + r10 + r11 + 2) >> 2;
                    let g_avg = (g00 + g01 + g10 + g11 + 2) >> 2;
                    let b_avg = (b00 + b01 + b10 + b11 + 2) >> 2;

                    let u = (((-38 * r_avg - 74 * g_avg + 112 * b_avg + 128) >> 8) + 128)
                        .clamp(16, 240) as u8;
                    let v = (((112 * r_avg - 94 * g_avg - 18 * b_avg + 128) >> 8) + 128)
                        .clamp(16, 240) as u8;
                    uv_row[x0] = u;
                    uv_row[x1] = v;
                }
            }

            Ok(out)
        }
        other => bail!("NV12 conversion expects Bgra8, Rgba8, or NV12 input, not {other:?}"),
    }
}

#[inline]
fn unpack_rgb(px: &[u8], is_bgra: bool) -> (i32, i32, i32) {
    if is_bgra {
        (px[2] as i32, px[1] as i32, px[0] as i32)
    } else {
        (px[0] as i32, px[1] as i32, px[2] as i32)
    }
}

#[inline]
fn rgb_to_y_bt601(r: i32, g: i32, b: i32) -> u8 {
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8
}

/// Sends whole frames uncompressed as `VideoCodec::RawBgra` (packed rows, fitted under
/// [`RAW_FRAME_MAX_BYTES`]; `format` says Bgra8 or Rgba8). Stand-in for a real codec until
/// Phase 5b: about 40 MB/s at 10 fps, so loopback or LAN only.
pub struct RawVideoEncoder {
    config: EncoderConfig,
    frame_counter: u64,
}

impl RawVideoEncoder {
    pub fn new(config: EncoderConfig) -> Self {
        Self {
            config,
            frame_counter: 0,
        }
    }

    /// Returns a reference to the current encoder configuration.
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }
}

impl VideoEncoder for RawVideoEncoder {
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        _force_keyframe: bool,
    ) -> Result<VideoFrameMessage> {
        let fitted = fit_raw_frame(frame, RAW_FRAME_MAX_BYTES)?;
        self.frame_counter += 1;
        Ok(VideoFrameMessage {
            frame_id: self.frame_counter,
            monitor_id: fitted.display_id,
            timestamp_us: fitted.timestamp_us,
            codec: VideoCodec::RawBgra,
            is_keyframe: true,
            width: fitted.width,
            height: fitted.height,
            stride: fitted.stride,
            format: fitted.pixel_format,
            payload: fitted.data,
        })
    }

    fn update_bitrate(&mut self, target_bitrate_kbps: u32) -> Result<()> {
        self.config.target_bitrate_kbps = target_bitrate_kbps;
        Ok(())
    }

    fn update_framerate(&mut self, target_fps: u32) -> Result<()> {
        self.config.target_fps = target_fps;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_raw_frame_packs_and_decimates() {
        // 4x2 Bgra8 frame at stride 20 (4 padding bytes); pixel (col, row) = [col, row, 0, 255].
        let mut data = Vec::new();
        for row in 0..2u8 {
            for col in 0..4u8 {
                data.extend_from_slice(&[col, row, 0, 255]);
            }
            data.extend_from_slice(&[0xEE; 4]);
        }
        let frame = CapturedFrame {
            frame_index: 7,
            timestamp_us: 9,
            display_id: 1,
            width: 4,
            height: 2,
            stride: 20,
            pixel_format: PixelFormat::Bgra8,
            data,
            is_dmabuf_or_metal_handle: false,
        };
        let packed = fit_raw_frame(&frame, 1024).unwrap();
        assert_eq!((packed.width, packed.height, packed.stride), (4, 2, 16));
        assert_eq!(packed.data.len(), 32);
        assert!(!packed.data.contains(&0xEE));
        let halved = fit_raw_frame(&frame, 8).unwrap();
        assert_eq!((halved.width, halved.height, halved.stride), (2, 1, 8));
        assert_eq!(halved.data, vec![0, 0, 0, 255, 2, 0, 0, 255]);
        assert!(fit_raw_frame(&frame, 3).is_err());
    }

    #[test]
    fn test_raw_encoder_emits_raw_bgra() {
        let frame = CapturedFrame {
            frame_index: 1,
            timestamp_us: 5,
            display_id: 2,
            width: 2,
            height: 2,
            stride: 8,
            pixel_format: PixelFormat::Bgra8,
            data: vec![7; 16],
            is_dmabuf_or_metal_handle: false,
        };
        let mut encoder = RawVideoEncoder::new(EncoderConfig::default());
        let msg = encoder.encode(&frame, false).unwrap();
        assert_eq!(msg.codec, VideoCodec::RawBgra);
        assert_eq!((msg.width, msg.height, msg.stride), (2, 2, 8));
        assert_eq!(msg.payload, vec![7; 16]);
        assert_eq!((msg.frame_id, msg.monitor_id, msg.timestamp_us), (1, 2, 5));
        assert!(msg.is_keyframe);
    }

    #[test]
    fn test_bgra_and_rgba_to_nv12_converts_strided_frames_and_rejects_invalid() {
        // 4x2 padded frame (stride = 20 = 4*4 + 4 padding bytes):
        // Left 2x2 block = pure white (255,255,255), right 2x2 block = pure black (0,0,0).
        let build_frame = |format: PixelFormat, left_rgb: [u8; 3], right_rgb: [u8; 3]| {
            let mut data = Vec::new();
            for _row in 0..2 {
                for col in 0..4 {
                    let [r, g, b] = if col < 2 { left_rgb } else { right_rgb };
                    match format {
                        PixelFormat::Bgra8 => data.extend_from_slice(&[b, g, r, 255]),
                        PixelFormat::Rgba8 => data.extend_from_slice(&[r, g, b, 255]),
                        _ => unreachable!(),
                    }
                }
                data.extend_from_slice(&[0xAA; 4]);
            }
            CapturedFrame {
                frame_index: 1,
                timestamp_us: 100,
                display_id: 1,
                width: 4,
                height: 2,
                stride: 20,
                pixel_format: format,
                data,
                is_dmabuf_or_metal_handle: false,
            }
        };

        let bgra_wb = build_frame(PixelFormat::Bgra8, [255, 255, 255], [0, 0, 0]);
        let nv12_bgra = bgra_or_rgba_to_nv12(&bgra_wb).expect("strided Bgra8 should convert");
        assert_eq!(nv12_bgra.len(), 4 * 2 * 3 / 2);
        // Y plane: two rows of [235, 235, 16, 16]
        assert_eq!(&nv12_bgra[..8], &[235, 235, 16, 16, 235, 235, 16, 16]);
        // UV plane: neutral chroma [128, 128, 128, 128]
        assert_eq!(&nv12_bgra[8..12], &[128, 128, 128, 128]);

        // Pure red (left) and pure blue (right) in Rgba8 vs Bgra8 must produce identical NV12.
        let rgba_rb = build_frame(PixelFormat::Rgba8, [255, 0, 0], [0, 0, 255]);
        let bgra_rb = build_frame(PixelFormat::Bgra8, [255, 0, 0], [0, 0, 255]);
        let nv12_rgba_rb = bgra_or_rgba_to_nv12(&rgba_rb).expect("strided Rgba8 should convert");
        let nv12_bgra_rb = bgra_or_rgba_to_nv12(&bgra_rb).expect("strided Bgra8 should convert");
        assert_eq!(nv12_rgba_rb, nv12_bgra_rb);
        // Pure red: Y=82, U=90, V=240; Pure blue: Y=41, U=240, V=110.
        assert_eq!(&nv12_rgba_rb[..4], &[82, 82, 41, 41]);
        assert_eq!(&nv12_rgba_rb[8..12], &[90, 240, 240, 110]);

        // Valid NV12 passthrough (with padded stride 6 -> tightly packed stride 4).
        let nv12_in = CapturedFrame {
            frame_index: 2,
            timestamp_us: 200,
            display_id: 1,
            width: 4,
            height: 2,
            stride: 6,
            pixel_format: PixelFormat::NV12,
            data: vec![
                16, 16, 235, 235, 0xEE, 0xEE, // Y row 0
                16, 16, 235, 235, 0xEE, 0xEE, // Y row 1
                128, 128, 128, 128, 0xEE, 0xEE, // UV row 0
            ],
            is_dmabuf_or_metal_handle: false,
        };
        let packed_nv12 = bgra_or_rgba_to_nv12(&nv12_in).expect("strided NV12 should pack");
        assert_eq!(
            packed_nv12,
            vec![16, 16, 235, 235, 16, 16, 235, 235, 128, 128, 128, 128]
        );

        // Reject zero dimensions, odd dimensions, truncated stride, truncated buffer, unsupported format.
        let mut zero_w = bgra_wb.clone();
        zero_w.width = 0;
        assert!(bgra_or_rgba_to_nv12(&zero_w).is_err());

        let mut odd_w = bgra_wb.clone();
        odd_w.width = 3;
        assert!(bgra_or_rgba_to_nv12(&odd_w).is_err());

        let mut odd_h = bgra_wb.clone();
        odd_h.height = 3;
        assert!(bgra_or_rgba_to_nv12(&odd_h).is_err());

        let mut bad_stride = bgra_wb.clone();
        bad_stride.stride = 12;
        assert!(bgra_or_rgba_to_nv12(&bad_stride).is_err());

        let mut truncated = bgra_wb.clone();
        truncated.data.truncate(16);
        assert!(bgra_or_rgba_to_nv12(&truncated).is_err());

        let mut unsupported = bgra_wb;
        unsupported.pixel_format = PixelFormat::YUV444P;
        assert!(bgra_or_rgba_to_nv12(&unsupported).is_err());
    }
}
