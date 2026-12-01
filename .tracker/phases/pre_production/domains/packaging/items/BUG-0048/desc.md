## Problem Description
packaging/windows/perigee.wxs:78-82 puts User="NT AUTHORITY\LocalService" in a built-in <Permission> element (MSI LockPermissions table) without a separate Domain="NT AUTHORITY" attribute, causing MSI install Error 1609. Split Domain="NT AUTHORITY" User="LocalService" (or use WixToolset.Util.wixext util:PermissionEx with well-known SIDs so localized Windows installations also succeed). Found in Phase 11 review (plan origin).

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
