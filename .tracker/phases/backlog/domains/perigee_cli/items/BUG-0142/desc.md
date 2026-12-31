## Problem Description
Phase 20b review Card 3: crates/perigee-cli/src/main.rs:160-176,564-570 and crates/perigee-tui/src/runner.rs:290-297,371-388 retain the previous session topology in window_topology_tx across auto-reconnect until the new host sends DisplayLayout.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
