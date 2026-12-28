## Problem Description
Imported from roadmap step `STEP 18BC`: Eliminate all 4 non-test .unwrap()/.expect()/.expect_err() call sites across perigee-common, perigee-host, and perigee-snapshots with unit tests (TASK-0232)
- Step ID: `STEP 18BC`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-common/src/store.rs`
  - `crates/perigee-host/src/host.rs`
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-snapshots/src/linux.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
