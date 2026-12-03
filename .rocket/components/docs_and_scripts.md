# docs, workspace hygiene & workflow scripts

## Notes
- Tracks Phase 1/4/4b/9 audit & spike reports (`docs/`), root `README.md` / `Cargo.toml` / `deny.toml`, and `scripts/phased-step.sh`.

## Current Gaps & Tracked Work
- **`TASK-0173` (Low):** Root `Cargo.toml` carries 31 unused `[workspace.dependencies]` entries, and legacy stand-in Linux capture/input files remain in `perigee-host`.
- **`TASK-0174` (Low):** `README.md` and crate docstrings still describe Phase 5a architecture and omit GStreamer/GBM prerequisites and `perigee-capture-broker`.
- **`BUG-0014` & `BUG-0020` (Low/Medium):** Workflow script hardening in `scripts/phased-step.sh`.
