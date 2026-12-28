## Problem Description
Imported from roadmap step `STEP 18B`: Add lazy, reusable ViewerEventLoop (EventLoopExtRunOnDemand::run_app_on_demand) in perigee-client so perigee-tui can launch and resume multiple wgpu + winit viewer sessions in one process without RecreationAttempt (FEAT-0005)
- Step ID: `STEP 18B`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-client/src/window.rs`
  - `crates/perigee-client/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
