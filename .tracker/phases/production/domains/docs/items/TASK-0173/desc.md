## Problem Description
Root `Cargo.toml:38-135` declares 31 `[workspace.dependencies]` entries with zero references in any workspace member crate (`simply-transfer-snapshots`, `glow`, `raw-window-handle`, `bytemuck`, `tiny-skia`, `taffy`, `image`, `png`, `rfd`, `notify`, `notify-rust`, `smithay-client-toolkit`, `wayland-backend`, `calloop`, `drm`, `input`, `libseat`, `udev`, `windows-sys`, `rav1e`, `quinn-proto`, `ed25519-dalek`, `aes-gcm`, `base64`, `hex`, `keyring-core`, `sysinfo`, `futures`, `async-trait`, `walkdir`, `tempfile`), plus unused `perigee-channels` in `crates/perigee-client/Cargo.toml:16` (until `FEAT-0006` wires it) and legacy stand-in `linux_capture.rs`/`linux_input.rs` (`wayland-protocols-wlr`, `x11rb`, `xkbcommon` usage audit). Prune unused dependencies from `Cargo.toml` and `Cargo.lock` to shrink attack surface, `cargo audit` exposure, and build times.

## Reproduction Steps
1. Inspect `docs`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `docs`
