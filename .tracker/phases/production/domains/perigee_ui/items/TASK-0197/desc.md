## Problem Description
Imported from roadmap step `STEP 14D`: Wire production perigee-ui (PerigeeApp::init) to shared ProfileStore (with one-time cosmic-config migration), remove hardcoded demo cards from production boot, and auto-persist mutations (FEAT-0005, BUG-0073)
- Step ID: `STEP 14D`
- Command: `/boost`
- Roadmap order: 4
- Target files:
  - `crates/perigee-ui/src/app.rs`
  - `crates/perigee-ui/src/lib.rs`
  - `crates/perigee-ui/src/main.rs`

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
