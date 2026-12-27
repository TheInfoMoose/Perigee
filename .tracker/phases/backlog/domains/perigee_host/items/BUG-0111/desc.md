## Problem Description
crates/perigee-host/src/backends/windows.rs:1320-1373 copies tex_desc.Width * 4 bytes and hardcodes PixelFormat::Bgra8 without checking map_dxgi_format_to_wire(tex_desc.Format.0 as u32), causing R/B swaps on RGBA outputs and corrupted half-width frames on 8-bpp HDR outputs. At windows.rs:1223-1238 and 1410-1422, if reinitialize_live_session(cached) fails on attempt 1, cached is dropped and subsequent retry passes None. Fix: validate tex_desc.Format via map_dxgi_format_to_wire and preserve cached across recovery retries.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
