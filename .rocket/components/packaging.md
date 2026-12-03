# packaging & CI workflows

## Overview
- Owns `.github/workflows/ci.yml`, `.github/workflows/release.yml`, and `packaging/{linux,macos,windows}/`.

## Current Gaps & Tracked Work
- **`BUG-0064` (Critical):** `cargo audit --deny warnings` fails every CI/release run on `RUSTSEC-2026-0543` (`chrono 0.4.45` via `russh`).
- **`BUG-0065` (Critical):** Missing GStreamer headers, SDKs, and AV1 plugins break Linux, Windows (`x64`/`arm64`), and macOS builds in `ci.yml` and `release.yml`.
- **`BUG-0075` (High):** `.deb`, `.rpm`, `.AppImage`, `.dmg`, `.zip`, and `.msi` omit GStreamer runtime libraries/plugins and macOS TCC `Info.plist` usage descriptions.
- **`BUG-0076` (High):** Windows MSI `LocalService` runs in isolated Session 0 and macOS plist runs as uncreated `_perigee` outside `Aqua`/`LoginWindow`, preventing screen capture and input injection.
- **`TASK-0067` & `TASK-0171` (Medium):** `release.yml` runs zero tests, and both workflows lack `timeout-minutes` and carry stale apt/Node-20 action configs.
- **`FEAT-0011` (Medium):** Split monolithic installers into the full `perigee` suite and lightweight `perigee-host` destination package (`R9`).
