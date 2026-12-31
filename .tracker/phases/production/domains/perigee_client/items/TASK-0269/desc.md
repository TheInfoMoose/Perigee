## Problem Description
STEP 21B spec gap: STEP 21B and `.phased/interfaces/phase-21.md` §2.2 require Linux `ClientVideoDecoder::decode_optional` to delegate `VideoCodec::AV1` to `GstreamerVideoDecoder::decode_optional`, which returns `Ok(None)` (`BufferKeepPipeline`) for the first `1..=MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` (6) non-error `appsink` timeouts. However, existing test `session::tests::test_session_pipeline_handles_corrupt_av1_without_crashing` in `crates/perigee-client/src/session.rs:1213-1261` (explicitly listed in `FORBIDDEN_SCOPE`) sends a single corrupt AV1 frame (`[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22, 0x33]`) and immediately awaits `ControlMessage::LossReport { missing_frames: vec![1] }` within 5s. Because GStreamer `av1parse` drops the invalid bytes without posting a bus error, `decode_optional` returns `Ok(None)` on frame 1 and `session.rs` emits no `LossReport`, causing `cargo test --workspace --all-targets --locked` in `POST_GATE` to fail. Location: `crates/perigee-client/src/session.rs:1213-1261`.
Lapse: L2 file outside ALLOWED_FILES
Kind: scope-lapse
Found during: STEP 21B (Neon)

## Reproduction Steps
n/a (spec gap)

## Fix Log & Agent Notes
