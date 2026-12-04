## Problem Description
Imported from roadmap step `STEP 13F`: Accept inbound QUIC bi-streams in QuicSessionBridge, deduplicate perigee-ui UiSessionController clipboard/bi-stream handling + in-memory test isolation & bounded timeouts, and add end-to-end host↔client bidirectional clipboard loopback test (BUG-0066, BUG-0069, FEAT-0006)
- Step ID: `STEP 13F`
- Command: `/boost`
- Roadmap order: 6
- Target files:
  - `crates/perigee-client/src/bridge.rs`
  - `crates/perigee-ui/src/session_controller.rs`
  - `crates/perigee-cli/tests/loopback.rs`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
