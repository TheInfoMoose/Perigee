## Problem Description
Imported from roadmap step `STEP 12D`: Use non-live NativeInputInjector::new_standin, non-probing compact StandInCapturer, and RawVideoEncoder in MediaMode::StandIn, removing 1–2 KiB truncation encoders (BUG-0028, BUG-0067, BUG-0072)
- Step ID: `STEP 12D`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-host/src/encoder.rs`
  - `crates/perigee-host/src/daemon.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
