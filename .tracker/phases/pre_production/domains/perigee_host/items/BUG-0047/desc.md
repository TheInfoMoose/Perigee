## Problem Description
packaging/windows/perigee.wxs:48-63 registers perigee-host.exe as an auto-start ownProcess Windows Service (Account=NT AUTHORITY\LocalService), but crates/perigee-host/src/main.rs is a plain console executable without StartServiceCtrlDispatcherW/SetServiceStatus. Windows SCM kills it after 30s with Error 1053 on every boot or manual start. Either implement Windows SCM integration in perigee-host or remove/defer ServiceInstall until SCM is implemented. Found in Phase 11 review (plan origin).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
