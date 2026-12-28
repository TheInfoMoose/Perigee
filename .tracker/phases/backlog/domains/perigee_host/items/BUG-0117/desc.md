## Problem Description
crates/perigee-host/src/encoder_mf.rs:1348,1514-1535 and crates/perigee-client/src/decode_mf.rs:1314,1525-1565. Both production worker call sites hardcode is_need_more_input = false (NeedMoreInput is handled via Ok(Mf*StepOutcome::NeedMoreInput) earlier), so the KeepActive branch exercised by unit tests is dead code in production and does not guard against breaking Ok(NeedMoreInput) worker handling.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
