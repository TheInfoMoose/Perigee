## Problem Description
Regression in crates/perigee-client/src/decode.rs:677-702 (GstreamerVideoDecoder::decode_optional TearDownAndFallbackToSoftware). A corrupt or slice-less initial keyframe followed by MAX_GST_CONSECUTIVE_BUFFERED_FRAMES (6) non-outputting frames (or 7 corrupt keyframes even after sw_decoder.decode_once fails) falls through unconditionally to self.fallback_to_software(&stall_err)?, permanently disabling vah264dec/vaav1dec for the rest of the session (regressing BUG-0030 / pre-Phase-21 decode() behavior). Fix: cache the first pre-decode keyframe payload on GstreamerVideoDecoder (cleared on first decoded frame or pipeline reset), probe sw_decoder.decode_once with current or cached keyframe on TearDownAndFallbackToSoftware, and only switch to software when software succeeds; update decode.rs:1833-1865 test.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
