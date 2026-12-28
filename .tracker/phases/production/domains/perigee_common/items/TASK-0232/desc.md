## Problem Description
Cargo.toml:34: remove unused perigee-cli from [workspace.dependencies], add [workspace.lints.clippy] (unwrap_used = deny, expect_used = deny) + clippy.toml (allow-unwrap-in-tests = true, allow-expect-in-tests = true) + [lints] workspace = true across all 10 member crates, and eliminate any non-test unwrap/expect calls.

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
