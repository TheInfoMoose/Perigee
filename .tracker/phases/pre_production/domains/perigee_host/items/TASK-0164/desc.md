## Problem Description
Imported from roadmap step `STEP 11DA`: Prevent SERVICE_STOP_PENDING after SERVICE_STOPPED in Windows SCM status tracking (BUG-0054)
- Step ID: `STEP 11DA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/windows_service.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
