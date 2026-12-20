## Problem Description
Imported from roadmap step `STEP 14A`: Fix .cargo/audit.toml (RUSTSEC-2026-0543) and harden .github/workflows/{ci,release}.yml (Linux GStreamer dev/runtime apt deps, release.yml workspace tests, job timeout-minutes, Node 24 actions, trimmed apt lists) (BUG-0064, BUG-0065, TASK-0067, TASK-0171)
- Step ID: `STEP 14A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `.cargo/audit.toml`
  - `.github/workflows/ci.yml`
  - `.github/workflows/release.yml`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
