## Problem Description
Imported from roadmap step `STEP 18C`: Scaffold crates/perigee-tui workspace member (ratatui + crossterm), Phosphor Black / CRT Amber theme, RAII TerminalModeGuard, and non-blocking TuiApp profile list / search / favorites state machine with Cargo.lock + cargo audit / cargo deny verification (FEAT-0005)
- Step ID: `STEP 18C`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `crates/perigee-tui/Cargo.toml`
  - `crates/perigee-tui/src/{lib.rs`
  - `terminal.rs`
  - `app.rs}`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
