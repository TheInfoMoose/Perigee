## Problem Description
crates/perigee-host/src/encoder_mf.rs:335-338,491-497,636-684 and sibling crates/perigee-client/src/decode_mf.rs:368-371,599-605,707-756 enumerate MFT_ENUM_FLAG_HARDWARE and MFT_ENUM_FLAG_ASYNCMFT and unlock MF_TRANSFORM_ASYNC_UNLOCK, then invoke ProcessInput/ProcessOutput directly without IMFMediaEventGenerator::GetEvent (METransformNeedInput / METransformHaveOutput). Per Windows MF Async MFT contract, synchronous ProcessInput/ProcessOutput returns MF_E_NOTACCEPTING / E_UNEXPECTED, breaking HW encode/decode and async SW MFTs. Fix: implement IMFMediaEventGenerator event-driven loop when MF_TRANSFORM_ASYNC != 0, keeping direct sync path only for sync MFTs.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
