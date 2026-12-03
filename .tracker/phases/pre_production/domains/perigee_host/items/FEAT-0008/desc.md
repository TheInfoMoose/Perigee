## Problem Description
Evaluation Decisions 3 & 5 (`docs/audit/13-evaluation.md:121-136`) designate headless operation and client-native resolution scaling as primary v1 requirements (`R6`). Today `crates/perigee-host/src/headless.rs` only runs a read-only `headless-check` sysfs probe; `TopologyMessage::DisplayLayout` is never transmitted over QUIC to `perigee-client`; and `TopologyMessage::ResizeRequest` (`crates/perigee-protocol/src/lib.rs:169-174`) is neither sent by any client nor handled by `perigee-host` (`daemon.rs:583-640`).

Deliverables (`R6`):
1. Stream `TopologyMessage::{DisplayLayout, DisplayAdded, DisplayRemoved}` over QUIC from `perigee-host` to `perigee-client`, and emit debounced `TopologyMessage::ResizeRequest` from client viewers (`perigee connect --window` and `perigee-ui`) when native scaling mode is enabled.
2. Implement host virtual display provisioning and dynamic mode switching (`vkms` configfs / compositor virtual output on Linux, virtual display driver on Windows, `CGVirtualDisplay` on macOS) so headless hosts render at the client's native resolution and DPI scale.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
