## Problem Description
Per Evaluation Decision 5 (`docs/audit/13-evaluation.md:135`), real low-latency audio should follow the core v1 media/input pipeline. Today `crates/perigee-host/src/audio.rs` emits fake zero-filled buffers and `crates/perigee-client/src/audio.rs` queues them in RAM without decoding or playback.

Deliverables:
1. Implement OS speaker loopback capture and optional client microphone capture (PipeWire on Linux, `ScreenCaptureKit`/CoreAudio on macOS, WASAPI loopback on Windows).
2. Encode and decode low-latency 20 ms stereo 48 kHz Opus frames (`AudioCodec::Opus`) gated by `enable_audio` / `enable_microphone` session settings, with adaptive jitter-buffer playback on the client.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
