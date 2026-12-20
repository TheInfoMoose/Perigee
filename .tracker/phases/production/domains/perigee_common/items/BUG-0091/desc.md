## Problem Description
Phase 14 review Finding #4 (crates/perigee-common/src/store.rs:153-231, 389-399; crates/perigee-ui/src/app.rs:611-646, 705-720). ProfileStore::save allows duplicate friendly_name entries written by perigee-ui (DuplicateConnection twice, ConfigureConnection->Save, same-named adds), which then cause perigee profile edit <id> --host ... (ProfileStore::upsert) to fail with DuplicateProfile even when --name is unchanged. Sibling: upsert matches id.trim() but stores untrimmed profile.id while normalize_favorite_ids matches untrimmed id.as_str(), dropping favorites. Fix: trim id/friendly_name/host_address in ProfileStore, align save/upsert uniqueness checks, and disambiguate duplicate names in perigee-ui.

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
