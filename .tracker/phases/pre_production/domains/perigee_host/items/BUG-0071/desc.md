## Problem Description
Under `--media follow-seat` (used by `packaging/linux/perigee-host.service:18`):
1. `worker_frame_message` (`crates/perigee-host/src/host.rs:662-680`) runs `fit_raw_frame(frame, RAW_FRAME_MAX_BYTES)` (`4 MiB`) inside `capture-worker` before writing frames over the local pipe to `WorkerCapturer`. A `1920x1080` BGRA8 frame (`8,294,400` bytes) exceeds `4 MiB` and is nearest-neighbor point-subsampled (`step = 2`) down to `960x540` (discarding 75% of pixels; `3840x2160` is decimated `step = 3` to `1280x720`) **even when `--codec av1` is active** on the parent `HostSessionEngine`!
2. `capture-worker` hardcodes `WORKER_FRAME_INTERVAL = Duration::from_millis(100)` (`10 FPS`) even when `LIVE_AV1_FPS` (`30 FPS`, `daemon.rs:37, 207`) is active.
3. `packaging/linux/perigee-host.service:18` launches `ExecStart=/usr/bin/perigee-host --media follow-seat` without `--codec av1`, defaulting the packaged systemd service to 40 MB/s uncompressed `RawBgra` over VPN links.

Pass full-resolution frames from `capture-worker` to `WorkerCapturer` via `memfd` / `SCM_RIGHTS` DMA-BUF or an un-decimated local pipe budget when `--codec av1` is enabled, pace `capture-worker` at the session's target FPS, and default live/service sessions to AV1.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
