## Problem Description
Imported from roadmap step `STEP 17D`: Add shared bgra_or_rgba_to_nv12 in encoder.rs, generalize Linux GstreamerVideoEncoder for AV1 + H.264 (vah264enc/openh264enc/x264enc), implement Windows MediaFoundationVideoEncoder (encoder_mf.rs, HW/SW MFT AV1 + H.264), and sync .rocket/components/perigee_host.toml (FEAT-0010; Carbon escalation candidate)
- Step ID: `STEP 17D`
- Command: `/boost`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/encoder.rs`
  - `crates/perigee-host/src/encoder_gst.rs`
  - `crates/perigee-host/src/encoder_mf.rs`
  - `crates/perigee-host/src/lib.rs`
  - `.rocket/components/perigee_host.toml`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
