## Problem Description
Imported from roadmap step `STEP 19BC`: Wire session-mismatch & bounded-retry clean exit (BUG-0130) and remove redundant pre-break desktop sync (BUG-0129) in Windows HostTool::CaptureWorker (BUG-0129, BUG-0130, BUG-0076, FEAT-0010)
- Step ID: `STEP 19BC`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-host/src/host.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
