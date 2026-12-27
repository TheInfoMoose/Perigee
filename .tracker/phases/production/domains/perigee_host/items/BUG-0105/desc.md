## Problem Description
crates/perigee-host/src/encoder_mf.rs:685-686 and sibling crates/perigee-client/src/decode_mf.rs:757-758 call ManuallyDrop::into_inner(out_buffers[0].pSample) and ManuallyDrop::into_inner(out_buffers[0].pEvents), failing Windows compilation with error[E0508]: cannot move out of type [MFT_OUTPUT_DATA_BUFFER; 1], a non-copy array (confirmed in Windows CI log). Fix: destructure let [out_buf] = out_buffers; (or use ManuallyDrop::take) in both encoder_mf.rs and decode_mf.rs.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
