## Problem Description
Imported from roadmap step `STEP 17F`: Extend HostCodec with H264, wire #[cfg(target_os = "windows")] build_live_media + outputs/snapshot, wire negotiate_video_codec in serve_connection (AV1 primary, H264 baseline), and update CLI/worker/broker codec plumbing (FEAT-0010)
- Step ID: `STEP 17F`
- Command: `/boost`
- Roadmap order: 6
- Target files:
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-host/src/host.rs`
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-host/src/backends/broker.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
