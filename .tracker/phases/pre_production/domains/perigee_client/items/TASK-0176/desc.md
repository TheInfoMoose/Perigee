## Problem Description
Imported from roadmap step `STEP 12A`: Forward pointer, mouse button, scroll wheel, and keyboard input from perigee connect --window to session.input_tx, inverting letterbox ViewportRect, and replace bare Escape/Ctrl+Q local exit with Ctrl+Alt+Shift+Q (BUG-0070)
- Step ID: `STEP 12A`
- Command: `/boost`
- Roadmap order: 1
- Target files:
  - `crates/perigee-client/src/window.rs`
  - `crates/perigee-client/src/lib.rs`
  - `crates/perigee-cli/src/main.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
