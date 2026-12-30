## Problem Description
Imported from roadmap step `STEP 20F`: Add --scaling <letterbox|native> to perigee connect and perigee profile add|edit, wire reconnect-safe resize/topology channels into run_connect_window, and add end-to-end host↔client topology & ResizeRequest loopback tests (FEAT-0008)
- Step ID: `STEP 20F`
- Command: `/boost`
- Roadmap order: 6
- Target files:
  - `crates/perigee-cli/src/{lib.rs`
  - `main.rs}`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
