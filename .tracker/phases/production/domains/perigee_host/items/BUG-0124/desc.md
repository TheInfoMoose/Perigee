## Problem Description
crates/perigee-host/src/daemon.rs:335-356 assigns encoder_config.codec before the #[cfg(not(any(target_os = "linux", target_os = "windows")))] arm unconditionally executes anyhow::bail!(). With cargo clippy --workspace --all-targets --locked -- -D warnings enabled on macos-latest in STEP 18BE, perigee-host fails to compile on macOS CI (exit 101). Fix by bailing early or gating the codec assignment under #[cfg(any(target_os = "linux", target_os = "windows"))].

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
