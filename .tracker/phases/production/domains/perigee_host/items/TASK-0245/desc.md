## Problem Description
Imported from roadmap step `STEP 19AA`: Extract cross-platform worker pipe protocol (worker_pipe.rs) with bidirectional InputEvent stdin framing and add Win32 WTS/Token/Pipe/Desktop features in root Cargo.toml (BUG-0076, FEAT-0010)
- Step ID: `STEP 19AA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `Cargo.toml`
  - `crates/perigee-host/src/backends/worker_pipe.rs`
  - `crates/perigee-host/src/backends/worker.rs`
  - `crates/perigee-host/src/backends/mod.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
