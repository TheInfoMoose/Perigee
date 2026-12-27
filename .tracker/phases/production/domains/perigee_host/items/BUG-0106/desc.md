## Problem Description
Confirmed in Windows CI log: crates/perigee-host/src/backends/windows.rs:1272 creates DxgiFrameGuard { duplication: &session.duplication }, holding an immutable borrow of *session across session.ensure_staging_texture(&tex_desc)? (line 1293) and session.last_frame = Some(...) (line 1338) until _frame_guard drops at line 1341. Fix: store an owned cloned IDXGIOutputDuplication COM handle inside DxgiFrameGuard (session.duplication.clone()) or split-borrow fields so ensure_staging_texture and last_frame do not conflict with the ReleaseFrame RAII guard.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
