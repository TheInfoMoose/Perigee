## Problem Description
Imported from roadmap step `STEP 18F`: Wire perigee tui and interactive TTY default launch into perigee-cli (keeping parse_cli_args(&[]) == Help and suppressing stderr tracing in TUI mode), update .rocket/components/perigee_tui.toml and README.md (FEAT-0005)
- Step ID: `STEP 18F`
- Command: `/goal`
- Roadmap order: 6
- Target files:
  - `crates/perigee-cli/{Cargo.toml`
  - `src/lib.rs`
  - `src/main.rs}`
  - `Cargo.lock`
  - `.rocket/components/perigee_tui.toml`
  - `README.md`

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
