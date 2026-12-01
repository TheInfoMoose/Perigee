## Problem Description
In crates/perigee-ui/src/app.rs:591-593, Message::OpenSettingsDrawer sets settings_drawer_open = true without reloading trust_state when active_settings_section == SettingsSection::Trust. External changes to known_hosts or trusted_clients (CLI/pairing) are not reflected until Refresh is clicked or the user navigates away and back.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
