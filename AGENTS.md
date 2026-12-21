# Perigee Workspace Agent Rules (`AGENTS.md`)

These rules apply unconditionally to all AI agents operating within the **Perigee** workspace.

## 1. Execution & Context Discipline
- **Single-Task Atomic Execution**: Execute one task from `STEPPED_IMPLEMENTATION_PLAN.md` (and see `docs/audit/` for audit reports) at a time. Never bundle unrelated crate changes into a single turn.
- **Module Extraction & Re-Export Invariant**: When extracting submodules (e.g., `src/models.rs`, `src/vault.rs`, `src/socket.rs`, `src/endpoint.rs`) from an existing crate's `src/lib.rs`, **always** `pub use` the public types, traits, and functions at the root of `src/lib.rs` so downstream workspace crates compile without breaking imports.
- **Activate Domain Skills First**: Before modifying any crate, read the corresponding workspace skill in `.agents/skills/`:
  - `perigee-quality-gate`: Mandatory pre-completion verification sequence.
  - `perigee-wire-and-quic`: For `perigee-common`, `perigee-protocol`, `perigee-net`, and `perigee-link`.
  - `perigee-st-channels`: For `perigee-channels` (`arboard` clipboard; SSH pairing and file transfer backed by Perigee-owned `perigee-link` / `perigee-snapshots`).
  - `perigee-capture-and-compositor`: For `perigee-host` and `perigee-client` (`wgpu`, `winit`, GStreamer VA-API/SW on Linux, DXGI + Windows Media Foundation on Windows, Wayland/uinput).

## 2. Strict Toolchain & Dependency Controls
- **Toolchain Baseline**: Rust `1.93+`, `edition = "2024"`, Cargo workspace `resolver = "3"`.
- **Locked Builds Only**: Every `cargo check`, `cargo clippy`, `cargo test`, and `cargo build` invocation **MUST** pass `--locked` (except inside an explicitly planned dependency-bump step that updates `Cargo.lock` and re-verifies `--locked` afterwards).
- **Zero Unplanned Dependency Drift**: Do **NOT** add, remove, or modify crate versions in `Cargo.toml` or `Cargo.lock` unless explicitly directed by the user or an approved plan step.
- **Owned Workspace Crates (No `ST_Rust_Age` or COSMIC Libraries)**:
  - `ST_Rust_Age` is archived; shared link/snapshot crates are owned and maintained directly inside Perigee (`crates/perigee-link`, `crates/perigee-snapshots`) with zero `ST_Rust_Age` ties.
  - COSMIC is a Linux Wayland **test ground only** — do **NOT** depend on `libcosmic`, `cosmic-config`, or `cosmic-comp`-specific protocols. The interactive client frontend is `crates/perigee-tui` (`ratatui` + `crossterm`, standard arrow/Tab/Enter/Esc bindings — no Vim bindings) launching the `wgpu` + `winit` viewport in `perigee-client` (with a toolkit-agnostic GUI optionally added later).
- **Wire Serialization Standard**: Always use `postcard` (`perigee_protocol::encode_wire_message`, `decode_wire_message`, `encode_length_prefixed`, `decode_length_prefixed`) with `MAX_WIRE_FRAME_BYTES` (16 MiB) bounds checking. Do **NOT** introduce `bincode`.

## 3. Code Quality, Safety & Error Handling
- **Error Boundaries**:
  - Library crates (`perigee-common`, `perigee-protocol`, `perigee-link`, `perigee-snapshots`) **MUST** define explicit typed errors via `thiserror::Error`.
  - Transport, channel, daemon, CLI, and TUI crates (`perigee-net`, `perigee-channels`, `perigee-client`, `perigee-host`, `perigee-cli`, `perigee-tui`) may use `anyhow::Result` with `.context(...)` at subsystem boundaries alongside typed domain errors.
- **Memory & Cryptographic Hygiene**:
  - All secret and token structs (`NodeIdentity` in `perigee-net`) **MUST** implement `zeroize::Zeroize` and zeroize on `Drop`, and redact secrets in `fmt::Debug`.
  - Node identity is the only long-lived secret: `NodeIdentity` (Ed25519, `<config dir>/identity.key`, 0600, written via `fsutil::write_private_file`). Trust lives in `trusted_clients` / `known_hosts` (`TrustedKeys`). Never log a pairing secret.
  - Never allow unannotated `unsafe` blocks. Every FFI call (`libc::setsockopt`, Win32 `SendInput`/`DXGI`, macOS `objc2`/`CGEvent`, Wayland/DRM/X11 handles) **MUST** be preceded by a `// SAFETY:` comment explaining pointer validity, lifetime, and thread-safety invariants.
- **Documentation & Linting**: Preserve existing module docstrings (`//!`) and item docstrings (`///`). All code must pass `cargo clippy --workspace --all-targets --locked -- -D warnings` with zero warnings.

## 4. Mandatory Quality Gate
Before declaring any task complete, you **MUST** run the verification script from `.agents/skills/perigee-quality-gate/scripts/verify-crate.sh <target-crate>` (or the equivalent `--locked` commands):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p <target-crate> --all-targets --locked
```
