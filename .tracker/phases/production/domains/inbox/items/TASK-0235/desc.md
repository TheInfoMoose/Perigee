## Problem Description
Imported from roadmap step `STEP 18BB`: Fix perigee-tui details clipping at 60x18 narrow & 84x18..21 wide (BUG-0120), horizontally window single-line inputs in Search, ProfileForm, PairForm, and TrustManager so 64-char hex keys & modal errors never clip, and expand TestBackend tests across (60, 18), (84, 18), and (120, 36) (BUG-0121, advances FEAT-0005)
- Step ID: `STEP 18BB`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `crates/perigee-tui/src/ui.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
