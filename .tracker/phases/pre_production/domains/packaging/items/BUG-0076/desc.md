## Problem Description
Both non-Linux background service configurations cannot capture the screen or inject input on their target OSes:
1. **Windows (`packaging/windows/perigee.wxs:48-57`):** Registers `PerigeeHost` under `Account="NT AUTHORITY\LocalService"`. Windows services run in isolated **Session 0**, which cannot access the interactive user desktop (`WinSta0\Default`) or logon/UAC desktop (`WinSta0\Winlogon`) for `IDXGIOutputDuplication` or `SendInput`. Unattended Windows remote desktop requires a `LocalSystem` service broker spawning per-session capture/input workers into the active WTS console session (`WTSGetActiveConsoleSessionId` + `WTSQueryUserToken` + `CreateProcessAsUserW`).
2. **macOS (`packaging/macos/com.theinfomoose.perigee-host.plist:18-32`):** Runs as system `LaunchDaemon` under `_perigee:_perigee` (which no installer creates, so `launchctl` fails immediately) outside the GUI console user's `Aqua`/`LoginWindow` session, where WindowServer connection, `ScreenCaptureKit`, and `CGEventPost` TCC permissions are unavailable.
3. All packaged service definitions (`perigee.wxs:57`, `perigee-host.plist:29`, `perigee-host.service:18`) default to `127.0.0.1:4433` with no onboarding command or config file to set the VPN interface/address.

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
