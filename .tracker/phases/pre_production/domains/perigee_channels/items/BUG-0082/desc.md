## Problem Description
Phase 13 review F5 (crates/perigee-channels/src/clipboard.rs:467-478): When local clipboard holds an image >MAX_CLIPBOARD_IMAGE_BYTES (12 MiB, e.g. 4K screenshot ~33 MiB), poll_local_clipboard returns None without updating last_content, causing arboard::get_image() to PNG-decode and allocate the full image every 200 ms. Record the rejected image hash/sentinel in last_content so it is skipped once.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
