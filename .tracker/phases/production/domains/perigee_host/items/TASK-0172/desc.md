## Problem Description
Eliminate CPU-side pixel copies and color conversions in the Linux/cross-platform media hot path:
1. `ExtDmabufCapturer::capture_next_frame` (`crates/perigee-host/src/backends/wayland_dmabuf.rs:553-559`) maps every GBM BO onto the CPU (`mapped.buffer().to_vec()`), and `GstreamerAv1Encoder` (`crates/perigee-host/src/encoder_gst.rs:303-326`) copies CPU bytes into `appsrc -> videoconvert`. Import DMA-BUF file descriptors directly into VA-API (`gstreamer-allocators` `DmaBufAllocator` / `vapostproc` -> `vaav1enc`) for zero-copy GPU encoding.
2. `GstreamerAv1Decoder` (`crates/perigee-client/src/decode.rs:171-178`) converts decoded YUV frames to RGBA8 on the CPU because `window.rs:381-387` rejects `NV12`/`YUV420P`/`YUV444P`. Wire multi-planar YUV textures and BT.709 color conversion directly into the `wgpu` WGSL fragment shader in `window.rs` (and retire or unify the unused CPU-only `WgpuRenderPipeline` in `crates/perigee-client/src/render.rs`).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
