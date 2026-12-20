## Problem Description
Phase 14 review Finding #1 (crates/perigee-ui/src/app.rs:300-340, 429-439). When profiles.json exists but ProfileStore::load() fails (malformed JSON or UnsupportedSchemaVersion), init_in_config_dir and with_profile_store log a warning, leave connection_cards empty, and still attach Some(store). Any subsequent UI mutation calls auto_persist_profiles() -> store.save(&catalog), silently overwriting and destroying the existing profiles.json. Fix: record load failure state, block auto_persist_profiles() from overwriting disk until recovered, and surface a UI error notice.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
