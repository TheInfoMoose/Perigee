## Problem Description
crates/perigee-host/src/encoder_mf.rs:819-821 and crates/perigee-client/src/decode_mf.rs:895-897 (wait_next_async_event). Blocking GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default()) has no timeout or cancellation; if an async MFT stalls mid-stream while session Drop calls worker.shutdown() -> handle.join(), teardown deadlocks indefinitely. Fix: use bounded MF_EVENT_FLAG_NO_WAIT polling + deadline or cancelable BeginGetEvent wait.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
