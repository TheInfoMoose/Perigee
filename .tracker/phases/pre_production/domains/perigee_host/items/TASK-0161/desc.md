## Problem Description
Imported from roadmap step `STEP 11CA`: Report SERVICE_STOP_PENDING on SCM stop/shutdown control before host teardown in perigee-host (BUG-0053)
- Step ID: `STEP 11CA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/windows_service.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
