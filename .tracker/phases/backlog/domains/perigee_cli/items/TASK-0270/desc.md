## Problem Description
In crates/perigee-cli/tests/loopback.rs:1267-1413 (test_real_host_and_client_h264_sustained_and_resize_roundtrip), the test only asserts >= 5 initial and >= 5 post-resize frames within 15s timeouts and does not verify bounded inter-frame receive/decode latency or absence of 2s decode stalls / LossReports. Fix: assert bounded per-frame latency well below the 2s stall threshold across initial and post-resize frames.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
