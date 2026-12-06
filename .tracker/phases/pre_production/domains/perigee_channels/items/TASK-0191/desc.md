## Problem Description
Imported from roadmap step `STEP 13BC`: Harden ClipboardChannelHandler: MAX_CLIPBOARD_TEXT_BYTES, spawn_blocking backend offload, seed_local_clipboard + non-immediate interval_at, and oversized local image hash cache with poll backoff (BUG-0078, BUG-0080, BUG-0081, BUG-0082)
- Step ID: `STEP 13BC`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `crates/perigee-channels/src/clipboard.rs`
  - `crates/perigee-channels/src/lib.rs`

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
