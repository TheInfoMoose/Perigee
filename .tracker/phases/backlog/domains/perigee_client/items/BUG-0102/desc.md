## Problem Description
In crates/perigee-client/src/window.rs (ViewerViewportState::drain_latest_frame / ViewerApp::drain_latest_frame), last_frame_size and window.set_title are updated before GpuState::upload_frame validates the pixel format and buffer layout. If an unsupported format (e.g. NV12) or invalid frame arrives with different dimensions after a valid frame, the title and CursorMoved coordinate mapping diverge from gpu.frame_texture. Return Result<bool> from GpuState::upload_frame and commit last_frame_size + set_title only on Ok(true).

## Reproduction Steps
1. Inspect `crates/perigee_client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_client`
