## Problem Description
Phase 20 review Card 6: main.rs:393 and runner.rs:162 call try_send_resize_request and discard false after ViewerViewportState already recorded last_sent_resize, preventing retry on transient wire_tx saturation.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
