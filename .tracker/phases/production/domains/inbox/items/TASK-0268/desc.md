## Problem Description
Imported from roadmap step `STEP 21B`: Implement VideoDecoder::decode_optional on Linux GstreamerVideoDecoder (delegated via GstreamerAv1Decoder + ClientVideoDecoder) with bounded non-error buffering tolerance, h264parse SPS/PPS retention, latest-sample draining, bounded stall recovery, and sustained + dynamic-resize H.264 loopback tests (FEAT-0010, FEAT-0008)
- Step ID: `STEP 21B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-client/src/decode.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
