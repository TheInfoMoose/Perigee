## Problem Description
Multiple interactive controls in `perigee-ui` are miswired or inert:
1. `AddDesktopModalTab::DevicesAudio` (`crates/perigee-ui/src/modal.rs:262-271`): clicking either `"Enable Remote Speaker Audio (Opus)"` or `"Enable Microphone Passthrough"` dispatches `Message::SelectAddModalTab(AddDesktopModalTab::DevicesAudio)` (a no-op tab re-select) instead of toggling `enable_speaker_audio` / `enable_mic_passthrough`.
2. `Resolution | Scaling` dropdown (`modal.rs:247-255`), `Authentication Mode` dropdown (`modal.rs:310`), and header `"Sort"` button (`crates/perigee-ui/src/app.rs:872`) have no message handlers.
3. Card context menu (`app.rs:967-993`) has no `Disconnect` action; an active session in `perigee-ui` can only be disconnected by deleting the connection profile (`app.rs:510`).
4. 10 of 11 Settings and Help drawer sections (`crates/perigee-ui/src/drawers.rs:232-251, 419-436`) render empty shells containing only a header, divider, and `Close` button.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
