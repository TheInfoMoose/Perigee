# perigee-snapshots

## Integration
- Perigee-owned workspace crate providing local volume discovery (`list_local_volumes`, `resolve_owning_volume`, `group_paths_by_volume`) and platform snapshot drivers (`LinuxSnapshotDriver`, `ApfsSnapshotDriver`, `VssSnapshotDriver`, `FallbackSnapshotDriver`).
- Consumed by `perigee-link` for consistent file transfer snapshots.
