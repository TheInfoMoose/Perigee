## Problem Description
Phase 19a F1 (regression, coder): Removing VideoCodec::H265 from ClientVideoDecoder::decode in crates/perigee-client/src/decode.rs left bail unused on target_os = windows (all remaining bail! calls are linux or not(linux|windows)), failing windows-latest cargo clippy -- -D warnings. Split line 11 into use anyhow::Result; and #[cfg(not(target_os = "windows"))] use anyhow::bail;.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
