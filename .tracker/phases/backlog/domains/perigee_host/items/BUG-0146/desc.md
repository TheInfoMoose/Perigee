## Problem Description
In crates/perigee-host/src/encoder_mf.rs:267-274 (H264AnnexBParamSetCache::process_access_unit), the leading-AUD scan checks nal.start == aud_insert_offset starting from 0. If an Annex-B IDR payload missing SPS/PPS starts with leading 0x00 zero_byte padding before an AUD start code (valid per H.264 Annex B B.2), nal.start == 1 fails 1 == 0 and SPS/PPS are prepended before the AUD instead of after it. Fix: check payload[aud_insert_offset..nal.start].iter().all(|&b| b == 0) and add a unit test.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
