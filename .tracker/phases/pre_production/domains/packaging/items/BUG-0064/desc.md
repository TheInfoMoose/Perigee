## Problem Description
`.github/workflows/ci.yml:42` and `.github/workflows/release.yml:82` execute `cargo audit --deny warnings`, which treats transitive `informational = "unmaintained"` advisories as hard failures (`exit 1`).

`Cargo.lock` pulls in `chrono 0.4.45` via `russh-util 0.52.0 -> russh 0.64.1 -> perigee-net` and `simply-transfer-link`, triggering `RUSTSEC-2026-0543` (`chrono is unmaintained`). Meanwhile `.cargo/audit.toml` only ignores `RUSTSEC-2026-0495` (`russh`), while `deny.toml` sets `unmaintained = "workspace"` (masking transitive unmaintained crates locally). As a result, `Security & Dependency Audit` has failed on every push and scheduled CI run since 2026-11-16.

Remediation: align `.cargo/audit.toml` with `deny.toml` (or replace redundant `cargo audit` with `cargo deny check advisories` / update `russh >= 0.65.0` once `ST_Rust_Age` drops `russh 0.64.1` and `chrono`, closing both `RUSTSEC-2026-0543` and `RUSTSEC-2026-0495`).

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
