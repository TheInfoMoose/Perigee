## Problem Description
packaging/macos/com.theinfomoose.perigee-host.plist:4-9 instructs operators to run perigee-host trust add against /Library/Application Support/Perigee (0700, _perigee:_perigee) without specifying sudo -u _perigee. Because fsutil::write_private_file writes 0600 files owned by the invoking user, running sudo without -u _perigee creates root:wheel 0600 files unreadable by the _perigee daemon. Found in Phase 11 review (plan origin).

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
