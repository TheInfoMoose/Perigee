## Problem Description
All three platform packaging pipelines omit runtime GStreamer shared libraries and AV1 codec plugins required by `perigee-host`, `perigee`, and `perigee-ui`:
1. **Linux (`packaging/linux/package-linux.sh`):** `.deb` `Depends:` (`:146`) omits `libgstreamer1.0-0`, `libgstreamer-plugins-base1.0-0`, and AV1 plugin packages (`gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-bad`, `gstreamer1.0-plugins-good`, `gstreamer1.0-vaapi`), while listing unused `libdrm2` and `libdbus-1-3`. `.rpm` `Requires:` (`:184`) omits GStreamer AV1 plugin packages. `.AppImage` (`:258-286`) bundles zero shared libraries or GStreamer plugins, and its fallback C extractor (`:435-535`) lacks `SIGTERM`/`SIGINT` child forwarding and `/tmp/appimage_perigee_*` cleanup on signal.
2. **macOS (`packaging/macos/package-macos.sh:36-59` & `Info.plist`):** Copies Mach-O binaries linked against `/opt/homebrew/.../libgstreamer-1.0.0.dylib` without bundling dylibs/plugins or rewriting paths via `install_name_tool` (`dyld: Library not loaded` on user Macs), and `Info.plist` lacks `NSScreenCaptureUsageDescription`.
3. **Windows (`packaging/windows/package-windows.ps1:53-58` & `perigee.wxs:31-74`):** Bundles `.exe` binaries without GStreamer runtime DLLs or plugins (`STATUS_DLL_NOT_FOUND` on clean Windows installs).

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
