## Problem Description
Imported from roadmap step `STEP 17E`: Implement Windows MediaFoundationVideoDecoder + nv12_to_bgra8 (decode_mf.rs, HW/SW MFT AV1 + H.264), generalize Linux GstreamerVideoDecoder for AV1 + H.264 (vah264dec/openh264dec/avdec_h264), update ClientVideoDecoder + ClientHello codec advertisement, and sync .rocket/components/perigee_client.toml (FEAT-0010; Carbon escalation candidate)
- Step ID: `STEP 17E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-client/src/decode_mf.rs`
  - `crates/perigee-client/src/decode.rs`
  - `crates/perigee-client/src/session.rs`
  - `crates/perigee-client/src/lib.rs`
  - `.rocket/components/perigee_client.toml`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
