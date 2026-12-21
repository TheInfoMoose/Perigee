## Problem Description
GitHub Actions Test (windows-latest) failed compiling crates/perigee-host/src/backends/windows.rs:452 with error[E0599]: no method named GetDesc found for struct IDXGIOutput. DXGI_OUTPUT_DESC contains HMONITOR, so windows 0.62.2 gates IDXGIOutput::GetDesc behind the Win32_Graphics_Gdi feature, which is missing from [workspace.dependencies].windows.features in root Cargo.toml.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
