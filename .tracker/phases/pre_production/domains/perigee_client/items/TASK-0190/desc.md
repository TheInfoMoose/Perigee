## Problem Description
Imported from roadmap step `STEP 13BB`: Gate GStreamer AV1 decoder to Linux (cfg(target_os = "linux")) in perigee-client and perigee-cli AV1 loopback test (BUG-0065)
- Step ID: `STEP 13BB`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-client/Cargo.toml`
  - `crates/perigee-client/src/decode.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
