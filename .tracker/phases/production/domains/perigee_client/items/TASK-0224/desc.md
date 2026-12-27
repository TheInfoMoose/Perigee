## Problem Description
Imported from roadmap step `STEP 17BC`: Fix Windows Media Foundation client decoder: E0508 destructure (BUG-0105), IMFMediaEventGenerator async MFT loop (BUG-0108), MF_E_TRANSFORM_NEED_MORE_INPUT buffering via VideoDecoder::decode_optional + session.rs wiring (BUG-0109), and RAII ShutdownObject (BUG-0110; Carbon escalation candidate)
- Step ID: `STEP 17BC`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-client/src/decode.rs`
  - `crates/perigee-client/src/decode_mf.rs`
  - `crates/perigee-client/src/session.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
