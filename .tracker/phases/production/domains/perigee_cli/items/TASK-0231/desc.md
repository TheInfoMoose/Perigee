## Problem Description
STEP 18C spec gap: `[POST_GATE]` invokes `cargo audit --deny warnings`, which fails with `error: no such command: audit` because `cargo-audit` is not installed in the container environment (`cargo-deny` is installed and `cargo deny check` passes with `advisories ok, bans ok, licenses ok, sources ok`). Location: `STEPPED_IMPLEMENTATION_PLAN.md` (STEP 18C `[POST_GATE]`).
Lapse: L4 other
Kind: scope-lapse
Found during: STEP 18C (Neon)

## Reproduction Steps
1. `cargo audit --deny warnings`
2. Observe: `error: no such command: audit`

## Fix Log & Agent Notes
