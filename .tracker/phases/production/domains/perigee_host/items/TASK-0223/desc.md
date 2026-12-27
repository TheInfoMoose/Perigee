## Problem Description
Imported from roadmap step `STEP 17BB`: Fix Windows Media Foundation host encoder: E0508 destructure (BUG-0105), IMFMediaEventGenerator async MFT loop (BUG-0108), CODECAPI_AVLowLatencyMode ordering + MF_E_TRANSFORM_NEED_MORE_INPUT buffering via VideoEncoder::encode_optional + daemon.rs wiring (BUG-0109), RAII ShutdownObject + true CleanPoint keyframes (BUG-0110; Carbon escalation candidate)
- Step ID: `STEP 17BB`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/encoder.rs`
  - `crates/perigee-host/src/encoder_mf.rs`
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
