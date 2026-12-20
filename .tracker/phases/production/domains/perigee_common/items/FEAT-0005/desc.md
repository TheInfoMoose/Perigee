## Problem Description
`ConnectionProfile` is defined in `crates/perigee-common/src/models.rs:7-26`, but profile persistence (`load_connection_profiles` / `save_connection_profiles`) is trapped inside `crates/perigee-ui` (`UI-02`), while `perigee-cli` (`crates/perigee-cli/Cargo.toml`) does not depend on `perigee-common` and cannot list, create, or connect using saved profiles, and `SessionState::Reconnecting` (`crates/perigee-client/src/session.rs:73-76`) + `ConnectionProfile::auto_reconnect` are completely unwired.

Deliverables (`R2`, `R7`, `UI-02`):
1. Implement a frontend-agnostic atomic profile store in `perigee-common` (stored in the Perigee config directory alongside `identity.key` / `known_hosts`, with import/export support).
2. Wire `perigee profile list|add|edit|remove` and `perigee connect <profile-or-host>` in `perigee-cli`, and share the exact same profile store in `perigee-ui`.
3. Implement automatic session reconnect (`SessionState::Reconnecting` with bounded exponential backoff) in `perigee-client` when `auto_reconnect` is enabled.

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
