## Problem Description
Imported from roadmap step `STEP 21A`: Constrain Windows Media Foundation H.264 encoding to zero-reorder Baseline (MF_MT_MPEG2_PROFILE = eAVEncH264VProfile_Base, CODECAPI_AVEncMPVDefaultBPictureCount = 0) and cache/prepend Annex-B SPS+PPS parameter sets on mid-stream keyframe/IDR payloads (FEAT-0010)
- Step ID: `STEP 21A`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `crates/perigee-host/src/encoder_mf.rs`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
