## Problem Description
Pre-existing in crates/perigee-snapshots/src/{linux,windows,macos}.rs (dormant until FEAT-0007 wires SnapshotDriver): linux.rs passes unescaped dev_path/mount_point/snapshot.id into sh -c, calls .unwrap() on SystemTime::duration_since(UNIX_EPOCH), and uses legacy st_snap_ prefix; windows.rs interpolates drive and snapshot.id into PowerShell -Command strings; macos.rs hardcodes literal id-placeholder in Snapshot.mount_point and leaves resolve_snapshot_path as a stub.

## Reproduction Steps
1. Inspect `crates/perigee_snapshots`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_snapshots`
