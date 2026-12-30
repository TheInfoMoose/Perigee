## Problem Description
Imported from roadmap step `STEP 19AC`: Wire Windows capture-worker (DXGI capture + stdin SendInput + desktop-switch reattach), HostSessionEngine::build_follow_seat_media, and MSI LocalSystem --media follow-seat --codec av1 service (BUG-0076, FEAT-0010)
- Step ID: `STEP 19AC`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/host.rs`
  - `crates/perigee-host/src/daemon.rs`
  - `crates/perigee-host/src/lib.rs`
  - `packaging/windows/perigee.wxs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
