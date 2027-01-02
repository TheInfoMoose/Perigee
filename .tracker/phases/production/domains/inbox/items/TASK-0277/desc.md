## Problem Description
Imported from roadmap step `STEP 22B`: Promote already-locked curve25519-dalek/subtle + workspace serde/serde_json/zeroize/crossterm into crate manifests (offline Cargo.lock sync) and implement RFC 9382 SPAKE2-Ed25519 + Host SAS (pake.rs) in perigee-link (Carbon escalation candidate)
- Step ID: `STEP 22B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `crates/{perigee-link`
  - `perigee-net`
  - `perigee-host`
  - `perigee-cli}/Cargo.toml`
  - `crates/perigee-link/src/{pake.rs`
  - `lib.rs}`
  - `.rocket/components/perigee_link.toml`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
