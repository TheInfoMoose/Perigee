## Problem Description
STEP 19AE spec gap: STEP 19AE removes ControlMessage::{SetTargetFps, SetQuality, KeepAlive} from perigee-protocol without listing crates/perigee-host/src/daemon.rs in ALLOWED_FILES, vs crates/perigee-host/src/daemon.rs:843 has a catch-all `_ => {}` arm in `match ctrl` that becomes an `unreachable-patterns` error under `cargo clippy --workspace --all-targets --locked -- -D warnings`. Location: `crates/perigee-host/src/daemon.rs:843`.
Lapse: L2 file outside ALLOWED_FILES
Kind: scope-lapse
Found during: STEP 19AE (Neon)

## Reproduction Steps
n/a (spec gap)

## Fix Log & Agent Notes
