## Problem Description
On Windows (`crates/perigee-host/src/backends/windows.rs`), `WindowsDxgiCapturer` probes `EnumOutputs(0)` once, drops COM handles without calling `IDXGIOutput1::DuplicateOutput`, and returns 64 KiB `0x7F`-filled buffers; `--media live` and `--media follow-seat` bail out (`daemon.rs:351-411`); and `WindowsSendInputInjector` only maps 19 special keys while passing raw Linux evdev scancodes as Win32 Set-1 scancodes (`windows.rs:657-697`).

Deliverables (`R12` — Windows):
1. Implement real `IDXGIOutputDuplication` (`AcquireNextFrame`, GPU/staging texture pitch copy, `DXGI_ERROR_ACCESS_LOST` desktop-switch recovery across user desktop and UAC/Winlogon).
2. Implement Windows hardware video encoding (Media Foundation AV1/HEVC / NVENC / AMF / QSV with software AV1 fallback).
3. Fix Win32 Set-1 + `KEYEVENTF_EXTENDEDKEY` scancode translation across the full keyboard and wire actual multi-monitor `SM_XVIRTUALSCREEN`..`SM_CYVIRTUALSCREEN` geometry into `MOUSEEVENTF_VIRTUALDESK`.
4. Implement a `LocalSystem` Windows SCM broker spawning per-session capture/input workers into the active WTS console session (`WinSta0\Default` and `WinSta0\Winlogon`).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
