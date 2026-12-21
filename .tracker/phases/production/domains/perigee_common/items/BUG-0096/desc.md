## Problem Description
In crates/perigee-common/src/store.rs:153,266-286, load() calls normalize_favorite_ids() which trims favorite_ids while leaving profiles[i].id untrimmed. set_favorite() computes canonical_id = profile.id.clone() (untrimmed) and retains fav != &canonical_id, failing to remove the trimmed favorite ID on legacy/hand-edited whitespace-padded profiles.json. Compare/store trimmed IDs in set_favorite and remove (or trim on load()) and add a unit test.

## Reproduction Steps
1. Inspect `crates/perigee-common`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-common`
