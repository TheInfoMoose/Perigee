## Problem Description
crates/perigee-host/src/windows_service.rs:85-102: ScmStatusTracker::transition checks stopped_reported but does not guard StartPending or Running against stop_pending_reported, allowing a backward state transition out of StopPending while leaving stop_pending_reported=true (suppressing subsequent StopPending reports).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
