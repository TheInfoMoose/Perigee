## Problem Description
Imported from roadmap step `STEP 15A`: Migrate simply-transfer-snapshots → crates/perigee-snapshots and simply-transfer-link → crates/perigee-link, delete vendor/ST_Rust_Age/ (incl. unused simply-transfer-crypto), rewire perigee-net, and drop ST_Rust_Age ties from Cargo.toml, Cargo.lock, deny.toml, .gitignore, and skills
- Step ID: `STEP 15A`
- Command: `/boost`
- Roadmap order: 1
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `deny.toml`
  - `.gitignore`
  - `crates/perigee-snapshots/*`
  - `crates/perigee-link/*`
  - `vendor/ST_Rust_Age/*`
  - `crates/perigee-net/{Cargo.toml`
  - `src/lib.rs`
  - `src/pairing.rs}`
  - `crates/perigee-channels/src/lib.rs`
  - `.agents/skills/{perigee-wire-and-quic`
  - `perigee-st-channels}/SKILL.md`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
