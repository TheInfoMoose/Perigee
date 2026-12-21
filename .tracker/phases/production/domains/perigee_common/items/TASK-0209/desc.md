## Problem Description
Imported from roadmap step `STEP 16A`: Normalize trimmed profile IDs in ProfileStore::set_favorite and ProfileStore::remove so legacy whitespace-padded IDs loaded from disk unfavorite and clean up reliably (BUG-0096, advances FEAT-0005)
- Step ID: `STEP 16A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-common/src/store.rs`

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
