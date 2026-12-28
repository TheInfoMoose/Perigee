## Problem Description
crates/perigee-tui/src/runner.rs:73-97,353-358: run_tui_action_with_launcher calls terminal_guard.suspend_for before LiveSessionLauncher::launch validates target/DNS/load_client_auth, causing full-screen terminal flicker on unpinned hosts and a blank normal terminal during QUIC handshake. Run preflight validation prior to suspending the terminal.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
