## Problem Description
Imported from roadmap step `STEP 22G`: Redesign perigee pair CLI (--code/--os-login + SAS confirmation + masked password + auto-pin + --save-profile) and add E2E 6-digit PAKE & SAS-confirmed OS-login loopback tests (FEAT-0005)
- Step ID: `STEP 22G`
- Command: `/goal`
- Roadmap order: 7
- Target files:
  - `crates/perigee-cli/src/{lib.rs`
  - `main.rs}`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
