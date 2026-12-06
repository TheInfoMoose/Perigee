## Problem Description
Imported from roadmap step `STEP 13BE`: Decouple inbound clipboard routing off ClientSessionPipeline::demux_loop via a bounded worker queue, gate routing on SessionState::Active, and seed client local clipboard before transitioning to Active (BUG-0080, BUG-0081)
- Step ID: `STEP 13BE`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-client/src/session.rs`

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
