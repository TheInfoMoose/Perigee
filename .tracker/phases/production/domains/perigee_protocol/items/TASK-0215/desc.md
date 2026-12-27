## Problem Description
Imported from roadmap step `STEP 17A`: Enable Windows Media Foundation/COM/Variant/WindowsAndMessaging features in root Cargo.toml, add Windows windows dep to perigee-client/Cargo.toml + offline Cargo.lock sync, and add negotiate_video_codec in perigee-protocol (FEAT-0010)
- Step ID: `STEP 17A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `crates/perigee-client/Cargo.toml`
  - `crates/perigee-protocol/src/lib.rs`
  - `crates/perigee-protocol/tests/wire_tests.rs`

## Reproduction Steps
1. Inspect `crates/perigee-protocol`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-protocol`
