## Problem Description
Imported from roadmap step `STEP 15B`: Delete crates/perigee-ui, vendor/libcosmic/, [patch."https://github.com/pop-os/libcosmic"], UI-only workspace deps, and .agents/skills/perigee-cosmic-iced-ui/; update Cargo.toml, Cargo.lock, deny.toml, and perigee-quality-gate skill (retires FEAT-0004, BUG-0057, BUG-0073, BUG-0074, BUG-0088, BUG-0089, BUG-0092, BUG-0094)
- Step ID: `STEP 15B`
- Command: `/boost`
- Roadmap order: 2
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `deny.toml`
  - `crates/perigee-ui/*`
  - `vendor/libcosmic/*`
  - `.agents/skills/perigee-cosmic-iced-ui/*`
  - `.agents/skills/perigee-quality-gate/SKILL.md`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
