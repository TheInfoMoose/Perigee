## Problem Description
`crates/perigee-host/src/backends/windows.rs:415` imports `windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN`, which is gated behind `feature = "Win32_Graphics_Direct3D"` in `windows = "0.62.2"`.

Root `Cargo.toml:74-83` omits `"Win32_Graphics_Direct3D"` from `[workspace.dependencies].windows.features`. Full `--workspace` builds only succeed by accident because `wgpu-hal 30.0.1` (pulled in by `perigee-client` / `perigee-ui`) enables `Win32_Graphics_Direct3D` via Cargo feature unification. Building or testing `perigee-host` standalone (`cargo check -p perigee-host --locked` or building a standalone `perigee-host` destination artifact per `R9`) fails on Windows with `unresolved import windows::Win32::Graphics::Direct3D`.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
