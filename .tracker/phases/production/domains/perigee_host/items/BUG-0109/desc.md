## Problem Description
crates/perigee-host/src/encoder_mf.rs:529-555,709-713,995-998 and sibling crates/perigee-client/src/decode_mf.rs:789-793,1013-1015 treat MF_E_TRANSFORM_NEED_MORE_INPUT as a fatal error and set *active = None. Additionally, encoder_mf.rs:552 sets CODECAPI_AVLowLatencyMode after SetOutputType/SetInputType instead of before. Buffered MFTs (CMSH264EncoderMFT, CMSH264DecoderMFT, AV1 Video Extension) enter a permanent teardown/reopen loop and never emit frames. Fix: set CODECAPI_AVLowLatencyMode before media types, never destroy *active on MF_E_TRANSFORM_NEED_MORE_INPUT, and handle initial buffering/draining cleanly.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
