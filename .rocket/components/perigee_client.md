# perigee-client

## Logic
- Manages `ClientSession`, `QuicSessionBridge`, `ClientSessionPipeline`, `GstreamerAv1Decoder`, and bare `wgpu` + `winit` presentation (`window.rs`).

## Current Gaps & Tracked Work
- **`BUG-0070` (Critical):** `run_viewer_window` (`src/window.rs`) never receives `input_tx`, drops all mouse move/click/wheel and keyboard events, and exits the viewer when `Escape` or `Ctrl+Q` is pressed — breaking interactive remote control (`R2`).
- **`TASK-0172` (Medium):** `window.rs` only uploads `Rgba8`/`Bgra8` textures (forcing CPU `videoconvert` in `decode.rs`), while `WgpuRenderPipeline` in `render.rs` is an unused CPU-only struct.
- **Cross-cutting features:** Automatic reconnect (`FEAT-0005`), bidirectional clipboard bi-streams (`FEAT-0006`), `TopologyMessage::ResizeRequest` (`FEAT-0008`), and Opus audio playback (`FEAT-0012`).
