## Problem Description
Imported from roadmap step `STEP 22C`: Add PAKE/OS-login protocol frames (protocol.rs), PairingHandler (trust.rs), pairing-only LinkServer mode (no QUIC DataPlane bind, auth_none("pair-pake"/"enroll") isolation), and unpinned Ed25519-only LinkClient::pair_pake + 2-stage OsEnrollmentLink in perigee-link
- Step ID: `STEP 22C`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-link/src/{protocol.rs`
  - `trust.rs`
  - `server.rs`
  - `client.rs}`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
