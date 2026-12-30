//! Cross-platform binary pipe protocol between host capture brokers and `capture-worker`
//! subprocesses.
//!
//! Stdout carries either `PRF1` raw binary frames (up to [`WORKER_MAX_PIPE_FRAME_BYTES`]) or
//! length-prefixed `postcard` [`WireMessage`] frames (`WireMessage::Video` /
//! `TopologyMessage::DisplayLayout`). Stdin carries length-prefixed `WireMessage::Input`
//! events and acts as the worker's lifeline (clean EOF on byte 0 signals polite shutdown).

use std::io::{Read, Write};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use perigee_protocol::{
    InputEvent, MAX_WIRE_FRAME_BYTES, MonitorInfo, PixelFormat, TopologyMessage, WireMessage,
    decode_wire_message, encode_length_prefixed,
};

use crate::CapturedFrame;

/// Maximum raw frame payload accepted across the `capture-worker` stdout pipe (64 MiB).
pub const WORKER_MAX_PIPE_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// 4-byte LE magic sentinel (`b"PRF1"`) introducing a raw binary worker frame header.
/// Strictly above `MAX_WIRE_FRAME_BYTES` and distinct from `0x7fff_ffff`.
pub(crate) const WORKER_RAW_FRAME_MAGIC: u32 = 0x5052_4631;

/// Fixed byte length of the raw binary worker frame header following [`WORKER_RAW_FRAME_MAGIC`]:
/// `frame_index` (8) + `timestamp_us` (8) + `display_id` (4) + `width` (4) + `height` (4) +
/// `stride` (4) + `pixel_format` (1) + `payload_len` (4).
pub(crate) const WORKER_RAW_FRAME_HEADER_LEN: usize = 37;

/// Callback invoked whenever the active capture worker reports a non-empty display layout.
pub type LayoutSink = Arc<dyn Fn(Vec<MonitorInfo>, u32) + Send + Sync>;

/// A decoded message received from a capture worker's stdout pipe.
#[derive(Debug, Clone)]
pub enum WorkerMessage {
    Frame(CapturedFrame),
    DisplayLayout(Vec<MonitorInfo>),
}

/// Validates raw frame dimensions and buffer bounds for the worker binary pipe protocol.
fn validate_worker_frame_geometry(
    width: u32,
    height: u32,
    stride: u32,
    payload_len: usize,
) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("capture worker frame has zero dimension ({width}x{height})");
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| anyhow::anyhow!("capture worker frame width overflows"))?;
    let stride_usize = stride as usize;
    if stride_usize < row_bytes {
        bail!("capture worker frame stride {stride} is smaller than row width {row_bytes}");
    }
    if payload_len > WORKER_MAX_PIPE_FRAME_BYTES {
        bail!(
            "capture worker frame payload {payload_len} exceeds {WORKER_MAX_PIPE_FRAME_BYTES}-byte pipe limit"
        );
    }
    let min_len = stride_usize
        .checked_mul((height as usize) - 1)
        .and_then(|v| v.checked_add(row_bytes))
        .ok_or_else(|| anyhow::anyhow!("capture worker frame dimensions overflow"))?;
    if payload_len < min_len {
        bail!(
            "capture worker frame payload {payload_len} is smaller than required {min_len} bytes for {width}x{height} stride {stride}"
        );
    }
    Ok(())
}

/// Writes one raw BGRA8/RGBA8 [`CapturedFrame`] directly to a capture worker stdout pipe using the
/// zero-postcard binary frame format (up to [`WORKER_MAX_PIPE_FRAME_BYTES`]).
pub fn write_worker_frame(writer: &mut impl Write, frame: &CapturedFrame) -> Result<()> {
    let pixel_format_tag: u8 = match frame.pixel_format {
        PixelFormat::Bgra8 => 0,
        PixelFormat::Rgba8 => 1,
        other => bail!("capture worker cannot write {other:?} frame"),
    };
    validate_worker_frame_geometry(frame.width, frame.height, frame.stride, frame.data.len())?;
    let payload_len = u32::try_from(frame.data.len())
        .context("capture worker frame payload length overflows u32")?;

    let mut header = [0u8; 4 + WORKER_RAW_FRAME_HEADER_LEN];
    header[0..4].copy_from_slice(&WORKER_RAW_FRAME_MAGIC.to_le_bytes());
    header[4..12].copy_from_slice(&frame.frame_index.to_le_bytes());
    header[12..20].copy_from_slice(&frame.timestamp_us.to_le_bytes());
    header[20..24].copy_from_slice(&frame.display_id.to_le_bytes());
    header[24..28].copy_from_slice(&frame.width.to_le_bytes());
    header[28..32].copy_from_slice(&frame.height.to_le_bytes());
    header[32..36].copy_from_slice(&frame.stride.to_le_bytes());
    header[36] = pixel_format_tag;
    header[37..41].copy_from_slice(&payload_len.to_le_bytes());

    writer
        .write_all(&header)
        .context("failed to write capture worker frame header")?;
    writer
        .write_all(&frame.data[..payload_len as usize])
        .context("failed to write capture worker frame payload")?;
    Ok(())
}

/// Reads one message from a capture worker: either a raw binary frame introduced by
/// [`WORKER_RAW_FRAME_MAGIC`] or a length-prefixed `WireMessage::Video` /
/// `TopologyMessage::DisplayLayout`.
pub fn read_worker_message(reader: &mut impl Read) -> Result<WorkerMessage> {
    let mut prefix = [0u8; 4];
    reader
        .read_exact(&mut prefix)
        .context("capture worker closed its output")?;
    let leading = u32::from_le_bytes(prefix);
    if leading == WORKER_RAW_FRAME_MAGIC {
        let mut header = [0u8; WORKER_RAW_FRAME_HEADER_LEN];
        reader
            .read_exact(&mut header)
            .context("capture worker sent a truncated raw frame header")?;
        let frame_index = u64::from_le_bytes([
            header[0], header[1], header[2], header[3], header[4], header[5], header[6], header[7],
        ]);
        let timestamp_us = u64::from_le_bytes([
            header[8], header[9], header[10], header[11], header[12], header[13], header[14],
            header[15],
        ]);
        let display_id = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
        let width = u32::from_le_bytes([header[20], header[21], header[22], header[23]]);
        let height = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
        let stride = u32::from_le_bytes([header[28], header[29], header[30], header[31]]);
        let pixel_format = match header[32] {
            0 => PixelFormat::Bgra8,
            1 => PixelFormat::Rgba8,
            tag => bail!("capture worker sent an unknown pixel format tag {tag}"),
        };
        let payload_len =
            u32::from_le_bytes([header[33], header[34], header[35], header[36]]) as usize;
        validate_worker_frame_geometry(width, height, stride, payload_len)?;
        let mut data = vec![0u8; payload_len];
        reader
            .read_exact(&mut data)
            .context("capture worker sent a truncated raw frame payload")?;
        return Ok(WorkerMessage::Frame(CapturedFrame {
            frame_index,
            timestamp_us,
            display_id,
            width,
            height,
            stride,
            pixel_format,
            data,
            is_dmabuf_or_metal_handle: false,
        }));
    }

    let len = leading as usize;
    if len > MAX_WIRE_FRAME_BYTES {
        bail!("capture worker sent a {len}-byte frame");
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .context("capture worker sent a truncated frame")?;
    match decode_wire_message(&body)? {
        WireMessage::Video(msg) => {
            if !matches!(msg.format, PixelFormat::Bgra8 | PixelFormat::Rgba8) {
                bail!("capture worker sent a {:?} frame", msg.format);
            }
            Ok(WorkerMessage::Frame(CapturedFrame {
                frame_index: msg.frame_id,
                timestamp_us: msg.timestamp_us,
                display_id: msg.monitor_id,
                width: msg.width,
                height: msg.height,
                stride: msg.stride,
                pixel_format: msg.format,
                data: msg.payload,
                is_dmabuf_or_metal_handle: false,
            }))
        }
        WireMessage::Topology(TopologyMessage::DisplayLayout { monitors }) => {
            Ok(WorkerMessage::DisplayLayout(monitors))
        }
        _ => bail!("capture worker sent an unsupported message"),
    }
}

/// Reads one raw frame from a capture worker, rejecting non-frame messages.
pub fn read_worker_frame(reader: &mut impl Read) -> Result<CapturedFrame> {
    match read_worker_message(reader)? {
        WorkerMessage::Frame(frame) => Ok(frame),
        _ => bail!("capture worker sent a non-video message"),
    }
}

/// Writes one length-prefixed [`WireMessage::Input`] event to a capture worker's stdin pipe and
/// flushes `writer`.
pub fn write_worker_input_event(writer: &mut impl Write, event: &InputEvent) -> Result<()> {
    let framed = encode_length_prefixed(&WireMessage::Input(event.clone()))
        .context("failed to encode capture worker input event")?;
    writer
        .write_all(&framed)
        .context("failed to write capture worker input event")?;
    writer
        .flush()
        .context("failed to flush capture worker input event")?;
    Ok(())
}

/// Reads one length-prefixed [`WireMessage::Input`] event from a capture worker's stdin pipe.
///
/// Returns `Ok(None)` on clean EOF at byte 0 of the 4-byte LE length prefix (signaling polite
/// worker shutdown). Partial header/payload EOF, oversized frames exceeding
/// [`MAX_WIRE_FRAME_BYTES`], and non-`WireMessage::Input` messages return `Err`.
pub fn read_worker_input_event(reader: &mut impl Read) -> Result<Option<InputEvent>> {
    let mut len_buf = [0u8; 4];
    let mut read_so_far = 0usize;
    while read_so_far < len_buf.len() {
        match reader.read(&mut len_buf[read_so_far..]) {
            Ok(0) => {
                if read_so_far == 0 {
                    return Ok(None);
                }
                bail!(
                    "capture worker input pipe closed after {read_so_far} of 4 length-prefix bytes"
                );
            }
            Ok(n) => read_so_far += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(e).context("failed to read capture worker input event length prefix");
            }
        }
    }

    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_WIRE_FRAME_BYTES {
        bail!(
            "capture worker input event payload {len} exceeds {MAX_WIRE_FRAME_BYTES}-byte wire limit"
        );
    }

    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .context("capture worker input pipe sent a truncated payload")?;
    match decode_wire_message(&body)? {
        WireMessage::Input(event) => Ok(Some(event)),
        other => bail!("capture worker input pipe received non-input message: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perigee_protocol::{ElementState, KeyModifiers};

    #[test]
    fn test_worker_pipe_frame_and_layout_roundtrip() {
        let frame = CapturedFrame {
            frame_index: 17,
            timestamp_us: 123_456,
            display_id: 2,
            width: 2,
            height: 2,
            stride: 8,
            pixel_format: PixelFormat::Bgra8,
            data: vec![
                1, 2, 3, 4, 5, 6, 7, 8, // row 0
                9, 10, 11, 12, 13, 14, 15, 16, // row 1
            ],
            is_dmabuf_or_metal_handle: true,
        };
        let monitors = vec![
            MonitorInfo {
                monitor_id: 1,
                name: "DISPLAY1".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                refresh_rate_hz: 60,
                is_primary: true,
            },
            MonitorInfo {
                monitor_id: 2,
                name: "DISPLAY2".to_string(),
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
                scale_factor: 1.25,
                refresh_rate_hz: 144,
                is_primary: false,
            },
        ];

        let mut pipe = Vec::new();
        write_worker_frame(&mut pipe, &frame).unwrap();
        let layout_bytes =
            encode_length_prefixed(&WireMessage::Topology(TopologyMessage::DisplayLayout {
                monitors: monitors.clone(),
            }))
            .unwrap();
        pipe.extend_from_slice(&layout_bytes);

        let mut cursor = pipe.as_slice();
        match read_worker_message(&mut cursor).unwrap() {
            WorkerMessage::Frame(decoded) => {
                assert_eq!(decoded.frame_index, frame.frame_index);
                assert_eq!(decoded.timestamp_us, frame.timestamp_us);
                assert_eq!(decoded.display_id, frame.display_id);
                assert_eq!(decoded.width, frame.width);
                assert_eq!(decoded.height, frame.height);
                assert_eq!(decoded.stride, frame.stride);
                assert_eq!(decoded.pixel_format, PixelFormat::Bgra8);
                assert_eq!(decoded.data, frame.data);
                assert!(!decoded.is_dmabuf_or_metal_handle);
            }
            other => panic!("expected WorkerMessage::Frame, got {other:?}"),
        }

        match read_worker_message(&mut cursor).unwrap() {
            WorkerMessage::DisplayLayout(decoded_monitors) => {
                assert_eq!(decoded_monitors, monitors);
            }
            other => panic!("expected WorkerMessage::DisplayLayout, got {other:?}"),
        }
    }

    #[test]
    fn test_worker_pipe_input_event_roundtrip_eof_and_rejection() {
        let mouse_event = InputEvent::MouseMove {
            monitor_id: 1,
            x: 640.5,
            y: 360.25,
            is_absolute: true,
        };
        let key_event = InputEvent::KeyEvent {
            key_code: 30,
            scancode: 30,
            state: ElementState::Pressed,
            modifiers: KeyModifiers {
                shift: true,
                ctrl: false,
                alt: false,
                logo: false,
            },
        };

        let mut pipe = Vec::new();
        write_worker_input_event(&mut pipe, &mouse_event).unwrap();
        write_worker_input_event(&mut pipe, &key_event).unwrap();

        let mut cursor = pipe.as_slice();
        assert_eq!(
            read_worker_input_event(&mut cursor).unwrap(),
            Some(mouse_event)
        );
        assert_eq!(
            read_worker_input_event(&mut cursor).unwrap(),
            Some(key_event)
        );
        assert_eq!(read_worker_input_event(&mut cursor).unwrap(), None);

        // Truncated 2-byte header must error.
        let mut truncated_header: &[u8] = &[0x04, 0x00];
        assert!(read_worker_input_event(&mut truncated_header).is_err());

        // Truncated payload must error.
        let mut truncated_payload = &pipe[..pipe.len() - 1];
        assert!(read_worker_input_event(&mut truncated_payload).is_ok());
        assert!(read_worker_input_event(&mut truncated_payload).is_err());

        // Oversized length prefix (> MAX_WIRE_FRAME_BYTES) must error.
        let oversized_len = (MAX_WIRE_FRAME_BYTES as u32) + 1;
        let oversized_bytes = oversized_len.to_le_bytes();
        let mut oversized_cursor = oversized_bytes.as_slice();
        assert!(read_worker_input_event(&mut oversized_cursor).is_err());

        // Non-input WireMessage::Topology must error.
        let topology_bytes =
            encode_length_prefixed(&WireMessage::Topology(TopologyMessage::DisplayLayout {
                monitors: Vec::new(),
            }))
            .unwrap();
        let mut topology_cursor = topology_bytes.as_slice();
        assert!(read_worker_input_event(&mut topology_cursor).is_err());
    }
}
