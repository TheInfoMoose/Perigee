## Problem Description
In crates/perigee-link/src/data.rs:79-82 and server.rs:86-88, DataPlane::bind spawns a detached tokio accept loop holding Arc<DataPlane> and never closes self.endpoint when LinkServer::serve_on drops (e.g. when PairingWindow::run completes or expires). Repeated in-process pairing on the same port fails with AddrInUse. Close endpoint and abort accept task on Drop (or skip binding DataPlane for pairing-only windows) before Phase 18 TUI / FEAT-0007.

## Reproduction Steps
1. Inspect `crates/perigee_link`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_link`
