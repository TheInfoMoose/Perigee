## Problem Description
Imported from roadmap step `STEP 11C`: Add non-root NT AUTHORITY\LocalService ServiceInstall with explicit --config-dir to Windows WiX installer (BUG-0010), and ship perigee.exe CLI in .zip and .msi (TASK-0067)
- Step ID: `STEP 11C`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `packaging/windows/perigee.wxs`
  - `packaging/windows/package-windows.ps1`

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
