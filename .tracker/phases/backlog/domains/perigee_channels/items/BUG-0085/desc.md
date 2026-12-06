## Problem Description
Phase 13b review Finding 2 (crates/perigee-channels/src/clipboard.rs:531-544): poll_local_clipboard deduplicates the warn! log for text > MAX_CLIPBOARD_TEXT_BYTES via skipped_text_hash, but still calls backend.get_text() and hashes the >12 MiB string every 200 ms. Add text_backoff_ticks matching OVERSIZED_IMAGE_POLL_SKIP_TICKS and reset on remote injection or valid/empty text read.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
