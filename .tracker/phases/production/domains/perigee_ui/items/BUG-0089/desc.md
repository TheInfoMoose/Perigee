## Problem Description
Phase 14 review Finding #2 (regression; crates/perigee-ui/src/app.rs:429-439, 611-646). AddDesktopModalState::default() leaves host_input empty. Message::SaveConnectionProfile pushes an empty-host card into connection_cards, after which ProfileStore::save() fails validate_profile with InvalidProfile on that save and every subsequent UI mutation for the rest of the session, silently losing all later edits. Fix: validate non-empty trimmed host_input (and derived friendly_name) before mutating connection_cards and keep the modal open with validation feedback.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
