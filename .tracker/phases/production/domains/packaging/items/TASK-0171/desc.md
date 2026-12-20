## Problem Description
`.github/workflows/ci.yml` and `.github/workflows/release.yml` currently:
1. Omit `timeout-minutes` on every job (allowing hung jobs to run for 360 minutes / 6 hours before cancellation).
2. Emit Node.js 20 deprecation warnings on `actions/checkout@v4` (and other v4 actions).
3. Install unused Linux `-dev` packages (`libdrm-dev`, `libinput-dev`, `libseat-dev`, `libudev-dev`, `libdbus-1-dev`) on every Ubuntu job.

Add explicit `timeout-minutes` (e.g., 15m for audit/lint, 25m for build-and-test, 45m for release), update GitHub Actions versions for Node 24 compatibility, and trim unused apt packages while keeping required `libwayland-dev`, `libgbm-dev`, `libxkbcommon-dev`, and GStreamer packages (`BUG-0065`).

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
