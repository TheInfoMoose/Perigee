## Problem Description
In crates/perigee-client/src/decode.rs:680-688 (GstreamerVideoDecoder::decode_optional), assigning cached_keyframe = Some(frame.clone()) when frame.is_keyframe overwrites/ignores any previously buffered pending_initial_keyframe (making try_software_fallback_probe's 2-candidate probe unreachable if a stalled valid initial keyframe is followed by a corrupt second keyframe) and eagerly clones the full compressed initial keyframe payload on every healthy startup. Fix: take prev_cached = self.pending_initial_keyframe.take() when !self.has_decoded_frame, pass prev_cached.as_ref() to try_software_fallback_probe, and clone frame only inside BufferKeepPipeline when frame.is_keyframe.

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
