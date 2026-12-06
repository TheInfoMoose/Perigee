## Problem Description
Imported from roadmap step `STEP 13BA`: Gate GStreamer AV1 encoder to Linux (cfg(target_os = "linux")) in perigee-host so macOS and Windows CI/release builds compile and pass without GStreamer SDKs (BUG-0065)
- Step ID: `STEP 13BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/Cargo.toml`
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-host/src/encoder.rs`
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
