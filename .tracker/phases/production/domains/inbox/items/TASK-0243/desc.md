## Problem Description
Imported from roadmap step `STEP 18CC`: Remove unused Cargo manifest dependencies (zeroize in perigee-common, tracing in perigee-cli/perigee-tui), gate perigee-snapshots tracing to cfg(not(target_os = "windows")), refresh Cargo.lock, and re-verify --locked (TASK-0240)
- Step ID: `STEP 18CC`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `crates/perigee-common/Cargo.toml`
  - `crates/perigee-cli/Cargo.toml`
  - `crates/perigee-tui/Cargo.toml`
  - `crates/perigee-snapshots/Cargo.toml`
  - `Cargo.lock`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
