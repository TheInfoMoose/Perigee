## Problem Description
crates/perigee-client/src/decode_mf.rs:915-925,1040-1047,1085-1088 and crates/perigee-host/src/encoder_mf.rs:839-851,1020-1026,1387-1398. Buffered async outputs pulled during wait_for_async_input_slot are stamped with the newly arriving frame's frame_id/timestamp_us/display_id/width/height (duplicate metadata on bursts), and early-returning pending_outputs.pop_front() in pull_output_async without draining new events leaves bursts > 1 permanently queued.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
