## Problem Description
Regression in crates/perigee-client/src/decode.rs:731-764 (interaction with crates/perigee-client/src/session.rs:556-606). When a Linux VA-API HW decoder stalls after buffering Frame 1 (valid keyframe) and 6 P-frames (Frames 2..7), try_software_fallback_probe decodes cached Frame 1 on a fresh SW decoder and returns Ok(Some(surface)) for Frame 7. ClientSessionPipeline emits FrameAck instead of ControlMessage::LossReport, leaving the SW decoder DPB missing Frames 2..7 so subsequent P-frames 8..60 decode against a stale reference until the next periodic IDR (keyframe_interval = 60) or a downstream decode error. Fix: when try_software_fallback_probe succeeds using cached_keyframe while !current_frame.is_keyframe, keep the switched SW decoder (*self = sw_decoder) but return Err (or trigger LossReport) so the host immediately emits a fresh IDR.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
