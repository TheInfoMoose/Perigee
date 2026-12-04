## Problem Description
Imported from roadmap step `STEP 13B`: Bound async waits and add datagram readiness/retry handling in perigee-net and perigee-client QUIC loopback tests so dropped loopback UDP frames cannot hang CI (BUG-0066)
- Step ID: `STEP 13B`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-net/src/manager.rs`
  - `crates/perigee-net/tests/quic_tests.rs`
  - `crates/perigee-client/src/bridge.rs`

## Reproduction Steps
1. Inspect `crates/perigee-net`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-net`
