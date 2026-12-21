## Problem Description
Imported from roadmap step `STEP 16B`: Add missing Windows (Win32_Graphics_Gdi) and macOS (objc2-*) features in Cargo.toml to restore Windows/macOS CI (BUG-0097, BUG-0098, advances TASK-0067) and prune 19 unused external [workspace.dependencies] while keeping tempfile, ratatui, and crossterm (advances TASK-0173)
- Step ID: `STEP 16B`
- Command: `/goal`
- Roadmap order: 2
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
