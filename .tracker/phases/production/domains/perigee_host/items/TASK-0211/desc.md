## Problem Description
Imported from roadmap step `STEP 16C`: Retire dead stand-in linux_capture.rs & linux_input.rs (perigee-host), relocate FrameCapturer + DRM_FORMAT_* to backends/mod.rs and pure-Rust evdev helpers to backends/evdev.rs, remove wayland-protocols-wlr/x11rb/xkbcommon from manifests + Cargo.lock, and sync .rocket/components/perigee_host.toml (TASK-0173)
- Step ID: `STEP 16C`
- Command: `/boost`
- Roadmap order: 3
- Target files:
  - `Cargo.toml`
  - `Cargo.lock`
  - `crates/perigee-host/Cargo.toml`
  - `crates/perigee-host/src/{lib.rs`
  - `daemon.rs}`
  - `crates/perigee-host/src/backends/{mod.rs`
  - `evdev.rs`
  - `linux_capture.rs`
  - `linux_input.rs`
  - `uinput.rs`
  - `wayland_dmabuf.rs`
  - `wayland_shm.rs`
  - `worker.rs}`
  - `.rocket/components/perigee_host.toml`

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
