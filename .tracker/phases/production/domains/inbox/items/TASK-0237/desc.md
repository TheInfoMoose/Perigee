## Problem Description
Imported from roadmap step `STEP 18BD`: Remove unused perigee-cli from root [workspace.dependencies], add [workspace.lints.clippy] (unwrap_used/expect_used denied) + clippy.toml (allow-*-in-tests = true) + [lints] workspace = true across all 10 member crates, and list clippy.toml in .rocket/components/docs_and_scripts.toml (TASK-0232)
- Step ID: `STEP 18BD`
- Command: `/goal`
- Roadmap order: 4
- Target files:
  - `Cargo.toml`
  - `clippy.toml`
  - `crates/*/Cargo.toml`
  - `.rocket/components/docs_and_scripts.toml`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
