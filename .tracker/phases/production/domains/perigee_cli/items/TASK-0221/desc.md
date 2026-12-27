## Problem Description
Imported from roadmap step `STEP 17G`: Update perigee CLI --codec help for h264 and add end-to-end host↔client H.264 roundtrip, AV1→H.264 negotiation fallback, and incompatible-codec rejection loopback tests (FEAT-0010)
- Step ID: `STEP 17G`
- Command: `/goal`
- Roadmap order: 7
- Target files:
  - `crates/perigee-cli/src/lib.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
