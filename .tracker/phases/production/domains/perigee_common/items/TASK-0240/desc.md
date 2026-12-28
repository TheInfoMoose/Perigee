## Problem Description
macOS CI emitted cargo::unused_dependencies warning for zeroize in crates/perigee-common/Cargo.toml:16 (zero references in src/). Sibling manifests: crates/perigee-cli/Cargo.toml:27 (tracing unused; only tracing_subscriber used), crates/perigee-tui/Cargo.toml:20 (tracing unused), and crates/perigee-snapshots/Cargo.toml:13 (tracing unused on Windows). Remove unused deps, gate perigee-snapshots tracing to cfg(not(target_os = "windows")), refresh Cargo.lock, and re-verify --locked.

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
