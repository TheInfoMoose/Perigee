## Problem Description
Imported from roadmap step `STEP 15F`: Execute full agent-side dependency & lockfile update (russh >= 0.65, arboard wayland-data-control, RustSec CVE/yank fixes, ratatui + crossterm TUI prep), clean .cargo/audit.toml & deny.toml, and pass cargo audit --deny warnings, cargo deny check, and --locked workspace gates (BUG-0064, BUG-0079)
- Step ID: `STEP 15F`
- Command: `/boost`
- Roadmap order: 6
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `.cargo/audit.toml`
  - `deny.toml`
  - `crates/perigee-link/*`
  - `crates/perigee-net/src/pairing.rs`

## Reproduction Steps
1. Inspect `crates/perigee-net`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-net`
