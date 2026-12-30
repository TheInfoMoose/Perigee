## Problem Description
Imported from roadmap step `STEP 19BB`: Add thread-local Win32 HDESK caching (BUG-0129), cross-platform desktop-sync & worker-recovery decision helpers, query_worker_session_ids, and blocking-pipe session-switch recovery tests in windows_worker.rs and backends/mod.rs (BUG-0129, BUG-0130, BUG-0076, FEAT-0010)
- Step ID: `STEP 19BB`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-host/src/backends/windows_worker.rs`
  - `crates/perigee-host/src/backends/mod.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
