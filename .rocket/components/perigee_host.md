# perigee-host

## Logic
- Linux Wayland capture (`ext-image-copy-capture-v1` SHM & GBM DMA-BUF), multi-output geometry, `/dev/uinput` input injection, `systemd-logind` seat0 following (`cosmic-greeter` -> user session) via privilege-separated `capture-broker`, and GStreamer VA-API/software AV1 encoding (`--codec av1`) work on Linux.

## Current Gaps & Tracked Work
- **Cross-platform CI & build blockers (`BUG-0028`, `BUG-0067`, `BUG-0068`):** `StandIn` runs live `CGEventPost`/`SendInput` and overrides `128x128` with OS display dimensions capped at 64 KiB (breaking `loopback.rs` on macOS/Windows), and standalone `-p perigee-host` fails on Windows without `Win32_Graphics_Direct3D`.
- **Linux `follow-seat` & default mode defects (`BUG-0071`, `BUG-0072`, `TASK-0103`, `TASK-0172`):** `capture-worker` point-subsamples 1080p/4K frames to `<= 4 MiB` and throttles to 10 FPS before AV1 encoding; `perigee-host.service` omits `--codec av1`; default `StandIn + Raw` emits 1-2 KiB truncated frames rejected by `perigee-client`; DMA-BUF capture still round-trips through CPU memory.
- **Unbuilt platform & v1 features (`FEAT-0008`, `FEAT-0009`, `FEAT-0010`, `FEAT-0012`):** Headless virtual output provisioning + `ResizeRequest` native scaling, real macOS `ScreenCaptureKit`/`VideoToolbox`, real Windows `IDXGIOutputDuplication` + Session-0 WTS console worker, and real Opus audio (replacing 50 Hz zero-byte stream spam in `BUG-0077`).
