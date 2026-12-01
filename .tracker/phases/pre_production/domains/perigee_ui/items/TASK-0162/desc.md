## Problem Description
Imported from roadmap step `STEP 11CB`: Remove known_hosts by label (BUG-0051) and reload trust_state on OpenSettingsDrawer when Trust is active (BUG-0052)
- Step ID: `STEP 11CB`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `crates/perigee-ui/src/trust.rs`
  - `crates/perigee-ui/src/app.rs`
  - `crates/perigee-ui/src/drawers.rs`

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
