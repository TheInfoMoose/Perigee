## Problem Description
Imported from roadmap step `STEP 11BA`: Fix Windows MSI LockPermissions Domain="NT AUTHORITY" / User="LocalService" (BUG-0048) and macOS plist sudo -u _perigee setup comment (BUG-0049)
- Step ID: `STEP 11BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `packaging/windows/perigee.wxs`
  - `packaging/macos/com.theinfomoose.perigee-host.plist`

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
