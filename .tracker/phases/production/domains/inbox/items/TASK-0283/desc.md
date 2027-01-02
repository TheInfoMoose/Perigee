## Problem Description
Imported from roadmap step `STEP 22H`: Redesign perigee-tui PairForm (6-Digit Code vs OS Login), add 2-step SasConfirm modal, auto-pin known_hosts + upsert ConnectionProfile, and close BUG-0121 dynamic [ERR] wrapping across 60x18/84x18/120x36 (BUG-0121, FEAT-0005)
- Step ID: `STEP 22H`
- Command: `/boost`
- Roadmap order: 8
- Target files:
  - `crates/perigee-tui/src/{forms.rs`
  - `app.rs`
  - `ui.rs`
  - `runner.rs`
  - `lib.rs}`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
