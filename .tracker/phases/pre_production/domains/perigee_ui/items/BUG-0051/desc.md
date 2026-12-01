## Problem Description
In crates/perigee-ui/src/trust.rs:149-186 and drawers.rs:194-199, add_entry uses TrustedKeys::pin for KnownHosts (allowing one host key under multiple labels), but Message::RemoveTrustedEntry only carries { list, key_hex } and TrustUiState::remove_entry calls TrustedKeys::remove(&key), silently deleting every known_hosts entry with that key instead of calling remove_label(&label) for KnownHosts.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
