## Problem Description
In `crates/perigee-ui/src/app.rs:155-157, 199-260`, `PerigeeApp::init` calls `PerigeeApp::new(core)`, which initializes `persistence_config: None` and populates `connection_cards` with two hardcoded fake workstations (`"macOS Workstation M3"` at `192.0.2.10:4433` and `"Wayland Arch Build Box"` at `192.0.2.11:4433`).

`PerigeeApp::with_persistence_config` (`app.rs:271-274`) is only called inside unit tests (`crates/perigee-ui/src/lib.rs:221, 253`) and never in `crates/perigee-ui/src/main.rs:49, 65` or `PerigeeApp::init`. Consequently, every profile added, edited, duplicated, or deleted in the production `perigee-ui` binary is discarded on exit, and users always start with two fake demo hosts.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
