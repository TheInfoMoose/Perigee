## Problem Description
crates/perigee-host/src/host.rs:912 calls crate::encode_ppm(&frame)? inside #[cfg(target_os = "windows")] HostTool::Snapshot, but crate::encode_ppm (crates/perigee-host/src/ppm.rs:9-15) takes 5 args (width, height, stride, format, data) as in the Linux arm at host.rs:779-785. Confirmed in Windows CI build failure (E0061). Fix: pass frame.width, frame.height, frame.stride, frame.pixel_format, &frame.data.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
