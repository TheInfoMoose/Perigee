## Problem Description
Imported from roadmap step `STEP 12B`: Add 64 MiB zero-postcard worker frame pipe framing, capture-worker --codec <raw|av1> full-res + elapsed-compensated FPS pacing, and default perigee-host.service to --codec av1 (BUG-0071, TASK-0103)
- Step ID: `STEP 12B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-host/src/host.rs`
  - `packaging/linux/perigee-host.service`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
