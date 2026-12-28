## Problem Description
Imported from roadmap step `STEP 18CB`: Fix perigee-tui wide Connection Details clipping across 84x20..24 (inner.height = 9..=13) using dynamic conservative wrapped-row estimation (estimate_wrapped_rows) and expand TestBackend tests across (84, 18), (84, 20), (84, 21), (84, 24), and (120, 36) for short & long profiles (BUG-0120, advances FEAT-0005)
- Step ID: `STEP 18CB`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-tui/src/ui.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
