## Problem Description
Imported from roadmap step `STEP 15C`: Remove retired perigee-ui from .github/workflows/release.yml and Linux/macOS/Windows packaging (AppRun, .desktop, metainfo.xml, package-linux.sh, Info.plist, package-macos.sh, package-windows.ps1, perigee.wxs), switching entrypoints and smoke checks to perigee + perigee-host (BUG-0065, TASK-0067)
- Step ID: `STEP 15C`
- Command: `/goal`
- Roadmap order: 3
- Target files:
  - `.github/workflows/release.yml`
  - `packaging/linux/{AppRun`
  - `com.theinfomoose.Perigee.desktop`
  - `com.theinfomoose.Perigee.metainfo.xml`
  - `package-linux.sh}`
  - `packaging/macos/{Info.plist`
  - `package-macos.sh}`
  - `packaging/windows/{package-windows.ps1`
  - `perigee.wxs}`

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
