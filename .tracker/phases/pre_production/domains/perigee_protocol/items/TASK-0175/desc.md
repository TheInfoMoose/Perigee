## Problem Description
Several unit tests in `perigee-host` and `perigee-client` invoke async channel `.recv().await` loops without `tokio::time::timeout`:
- `crates/perigee-host/src/lib.rs:353-375` (`test_daemon_session_lifecycle_and_audio_loopback`)
- `crates/perigee-client/src/session.rs:537, 560, 620, 650, 728, 821, 929`

Wrap every async `.recv().await` in unit tests with a bounded `tokio::time::timeout` so future regressions fail fast instead of stalling CI runners. Also audit dead protocol variants in `crates/perigee-protocol/src/lib.rs` (`VideoCodec::{H265, H264}`, `AudioCodec::Pcm16Le`, `ControlMessage::{BandwidthEstimate, SetTargetFps, SetQuality, KeepAlive}`, `InputEvent::{TouchEvent, TextInput}`) and either wire or prune unused variants before v1.0 wire freeze.

## Reproduction Steps
1. Inspect `crates/perigee-protocol`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-protocol`
