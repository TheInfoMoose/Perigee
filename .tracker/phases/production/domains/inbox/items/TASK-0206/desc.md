## Problem Description
Imported from roadmap step `STEP 15E`: Fix Phase 14 shared perigee-common (ProfileStore save/upsert friendly_name uniqueness & trimming, import_json favorite_ids preservation & ImportParse variant) and perigee-client (connect_mtls bounded by handshake_timeout, mid-handshake cancel bridge.disconnect) defects (BUG-0090, BUG-0091, BUG-0093, BUG-0095)
- Step ID: `STEP 15E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-common/src/store.rs`
  - `crates/perigee-client/src/connect.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
