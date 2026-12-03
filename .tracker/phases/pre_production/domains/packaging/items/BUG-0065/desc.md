## Problem Description
Phase 8 (`1485b0a`) added unconditional `gstreamer`, `gstreamer-app`, and `gstreamer-video` dependencies to `crates/perigee-host/Cargo.toml:17-19` and `crates/perigee-client/Cargo.toml:13-15` (pulled transitively into `perigee-cli` and `perigee-ui`), without updating `.github/workflows/ci.yml` or `.github/workflows/release.yml`:

1. **Linux (`ubuntu-latest` / `ubuntu-24.04-arm`):** `ci.yml:59-70, 104-114` and `release.yml:50-60, 141-155` do not install `libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`, or runtime AV1 plugins (`gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-bad`, `gstreamer1.0-plugins-good`, `gstreamer1.0-vaapi`). `gstreamer-sys` fails `pkg-config` probing with exit code 101 in `Code Quality & Clippy` on every push.
2. **Windows (`windows-latest` x64 & `windows-11-arm` ARM64):** `ci.yml:95` and `release.yml:110-117` have zero GStreamer MSVC SDK or `pkg-config` setup (and upstream GStreamer lacks preinstalled `aarch64-pc-windows-msvc` binaries on `windows-11-arm`), plus `release.yml:198-200` smoke tests fail with `STATUS_DLL_NOT_FOUND` (`gstreamer-1.0-0.dll`) when GStreamer `bin/` is absent from `PATH`.
3. **macOS (`macos-latest`):** `ci.yml:95` and `release.yml:106-109` do not explicitly install/pin `gstreamer` and `pkg-config`.

Remediation: install GStreamer dev headers and AV1 plugins on Linux CI/release runners, and either gate GStreamer behind a Linux/feature boundary (pairing Windows/macOS with OS-native or pure-Rust codecs) or provision GStreamer SDKs and runtime library paths across Windows and macOS runners.

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
