## Problem Description
Imported from roadmap step `STEP 19BA`: Gate use anyhow::bail; under #[cfg(not(target_os = "windows"))] in perigee-client/src/decode.rs to fix Windows Clippy unused_imports (BUG-0128, TASK-0175)
- Step ID: `STEP 19BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-client/src/decode.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
