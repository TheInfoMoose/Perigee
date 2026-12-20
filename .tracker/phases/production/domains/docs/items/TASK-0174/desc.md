## Problem Description
`README.md` and several crate-level docstrings are out of date relative to Phases 8-11g and hide current limitations:
1. `README.md:18-26` still describes Phase 5a status (claims Capture is SHM output 0 only, Encode/Decode is a 1-2 KiB stand-in without mentioning `--codec av1` or `perigee connect --window`, and omits that `--window` currently lacks input forwarding per `BUG-0070`).
2. `README.md:31` claims Linux builds only require `pkg-config` and `libxkbcommon-dev` (omitting `libwayland-dev`, `libgbm-dev`, `libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`, and runtime GStreamer plugins).
3. `README.md:93-101` still states `perigee-host.service` runs with `CAP_SETUID` and `CAP_SETGID`, contradicting Phase 10's privilege-separated `perigee-capture-broker.socket` + `perigee-capture-broker.service` architecture.
4. Stale docstrings remain in `crates/perigee-host/src/lib.rs:3`, `crates/perigee-client/src/lib.rs:3`, `crates/perigee-host/src/backends/wayland_shm.rs:7`, and `crates/perigee-host/src/backends/uinput.rs:6-7`.

## Reproduction Steps
1. Inspect `docs`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `docs`
