## Problem Description
Imported from roadmap step `STEP 19AE`: Prune dead wire variants (VideoCodec::H265, AudioCodec::Pcm16Le, ControlMessage::{SetTargetFps, SetQuality, KeepAlive}, ColorSubsampling) from perigee-protocol, document retained roadmap variants, and update perigee-client (TASK-0175)
- Step ID: `STEP 19AE`
- Command: `/goal`
- Roadmap order: 5
- Target files:
  - `crates/perigee-protocol/src/lib.rs`
  - `crates/perigee-protocol/tests/wire_tests.rs`
  - `crates/perigee-client/src/decode.rs`
  - `crates/perigee-client/src/decode_mf.rs`
  - `crates/perigee-client/src/session.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
