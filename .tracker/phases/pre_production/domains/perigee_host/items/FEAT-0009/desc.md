## Problem Description
On macOS (`crates/perigee-host/src/backends/macos.rs`, `encoder.rs:160-233`), `MacOsScreenCaptureKitCapturer` is a stand-in returning 64 KiB `0x90`-filled buffers without creating an `SCStream`, `MacOsVideoToolboxEncoder` slices 2048 raw bytes without calling `VideoToolbox`, `--media live` bails out (`daemon.rs:351-359`), and `map_scancode_to_macos_keycode` (`macos.rs:469-486`) only maps 12 special keys with hardcoded `2560x1440` coordinates.

Deliverables (`R12` — macOS):
1. Implement real `ScreenCaptureKit` (`SCShareableContent` + `SCStream` `IOSurface` NV12/BGRA) multi-display frame capture with dirty-rect / frame-pacing callbacks.
2. Implement real `VideoToolbox` hardware encoding (with software AV1 fallback) and client hardware decode on Apple Silicon / Intel macOS.
3. Implement full USB-HID/evdev -> `CGKeyCode` keyboard mapping, multi-monitor Quartz global coordinate mapping, distinct mouse button handling, TCC preflight/request helpers (`CGPreflightScreenCaptureAccess`, `AXIsProcessTrustedWithOptions`), and `Aqua`/`LoginWindow` LaunchAgent integration.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
