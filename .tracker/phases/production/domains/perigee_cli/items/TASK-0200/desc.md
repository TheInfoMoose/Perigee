## Problem Description
STEP 14C spec gap: Contract & Behavior item 2 requires adding `pub auto_reconnect: Option<bool>` to `ConnectArgs` in `crates/perigee-cli/src/lib.rs`, and POST_GATE runs `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --all-targets --locked`. However, `crates/perigee-cli/tests/loopback.rs:255-264` constructs a `ConnectArgs { ... }` struct literal without `..Default::default()`, and `crates/perigee-cli/tests/loopback.rs` is not listed in `ALLOWED_FILES`. Adding `auto_reconnect: None,` (1 line) at that callsite is required for `tests/loopback.rs` to compile. Location: `crates/perigee-cli/tests/loopback.rs:255`.
Lapse: L2 file outside ALLOWED_FILES
Kind: scope-lapse
Found during: STEP 14C (Neon)

## Reproduction Steps
n/a (spec gap)

## Fix Log & Agent Notes
