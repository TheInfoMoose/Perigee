## Problem Description
Phase 13 review F1 (crates/perigee-channels/src/clipboard.rs:449-460, crates/perigee-host/src/daemon.rs:1133-1144,1165-1172, crates/perigee-client/src/bridge.rs:64-65,149-154): poll_local_clipboard imposes no size cap on ClipboardPayload::Text. Copying >16 MiB text fails encode_length_prefixed with FrameTooLarge, stopping the host session or exiting the client outbound_handle. Enforce MAX_CLIPBOARD_TEXT_BYTES (12 MiB) in poll_local_clipboard (recording rejected digest) and treat WireMessage::Channel encode errors as non-fatal drops in host/client outbound pumps.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
