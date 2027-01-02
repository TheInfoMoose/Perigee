## Problem Description
Imported from roadmap step `STEP 22F`: Switch host_config_dir to unified default_host_config_dir, embed HostPairingService into PerigeeHostDaemon/bind_host/run_host, add perigee-host identity --sas, and upgrade perigee-host pair to 6-digit PAKE with pairing_ticket.json handoff
- Step ID: `STEP 22F`
- Command: `/boost`
- Roadmap order: 6
- Target files:
  - `crates/perigee-host/src/{daemon.rs`
  - `host.rs`
  - `lib.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
