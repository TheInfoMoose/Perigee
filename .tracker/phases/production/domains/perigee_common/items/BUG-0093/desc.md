## Problem Description
Phase 14 review Card #6 / Independent Finding #5 (crates/perigee-common/src/store.rs:282-359). ProfileStore::import_json drops imported_catalog.favorite_ids on export_json -> import_json, and attributes malformed imported JSON errors to self.path (local profiles.json) in ProfileStoreError::Parse. Fix: remap imported favorite_ids across reassigned UUIDs and separate import parse errors from on-disk store parse errors.

## Reproduction Steps
1. Inspect `crates/perigee_common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_common`
