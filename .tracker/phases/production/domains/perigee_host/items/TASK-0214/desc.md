## Problem Description
Imported from roadmap step `STEP 16F`: Refresh stale README.md (status table, Linux build/runtime deps, split capture-broker service docs, remove perigee-ui/libcosmic/simply-transfer-link) and stale crate/module docstrings across perigee-host and perigee-client (TASK-0174)
- Step ID: `STEP 16F`
- Command: `/goal`
- Roadmap order: 6
- Target files:
  - `README.md`
  - `crates/perigee-host/src/lib.rs`
  - `crates/perigee-client/src/{lib.rs`
  - `render.rs}`
  - `crates/perigee-host/src/backends/{wayland_shm.rs`
  - `uinput.rs`
  - `worker.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
