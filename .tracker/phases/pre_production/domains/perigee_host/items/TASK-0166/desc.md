## Problem Description
Imported from roadmap step `STEP 11EA`: Reject backward StartPending/Running transitions after StopPending in ScmStatusTracker (BUG-0059)
- Step ID: `STEP 11EA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/windows_service.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
