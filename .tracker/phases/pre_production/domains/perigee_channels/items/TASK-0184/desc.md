## Problem Description
Imported from roadmap step `STEP 13C`: Abstract ClipboardBackend (SystemClipboardBackend + MemoryClipboardBackend/MemoryClipboardHandle) for test isolation and fix ClipboardChannelHandler lock-across-await, cancellation, deterministic echo suppression, image bounds, and error propagation (BUG-0069, BUG-0077, FEAT-0006)
- Step ID: `STEP 13C`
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
