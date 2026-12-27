## Problem Description
Imported from roadmap step `STEP 17BA`: Fix Windows HostTool::Snapshot encode_ppm arity (BUG-0104), DxgiFrameGuard E0502 borrow conflict (BUG-0106), and non-live virtual_desktop_bounds() GetSystemMetrics leak (BUG-0107)
- Step ID: `STEP 17BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/host.rs`
  - `crates/perigee-host/src/backends/windows.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
