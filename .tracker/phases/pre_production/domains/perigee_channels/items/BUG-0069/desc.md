## Problem Description
`ClipboardChannelHandler::new()` (`crates/perigee-channels/src/clipboard.rs:38-46`) opens the real system clipboard via `arboard::Clipboard::new()` whenever `VirtualChannelManager::new()` is constructed.

During `cargo test --workspace`, three tests concurrently write text and RGBA images directly to the real host OS clipboard (`cb.set_text` / `cb.set_image` at `clipboard.rs:148, 174`):
1. `crates/perigee-channels/src/lib.rs:45-92` (`test_route_channel_message_all_variants`)
2. `crates/perigee-channels/src/lib.rs:95-124` (`test_route_channel_message_postcard_wire_roundtrip`)
3. `crates/perigee-ui/src/session_controller.rs:990-995` (`test_connect_session_end_to_end_loopback`)

This clobbers developer clipboards locally and causes Win32 `OpenClipboard` global HWND lock contention on Windows and `NSPasteboard`/`pasteboardd` hangs in headless macOS SSH/CI environments. Inject a clipboard backend trait or in-memory test backend so unit/integration tests never touch the OS pasteboard.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
