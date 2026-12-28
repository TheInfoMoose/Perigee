## Problem Description
crates/perigee-tui/src/ui.rs:107-112,492-665,742-875: 64-char Ed25519 hex keys wrap even at 120x36 (inner widths 68/72), clipping error/hint lines in TrustManager and PairForm; Search clips typed tail past width - 5; TestBackend test omits (84, 18), 64-hex+error modals, and detail field assertions. Horizontally window single-line inputs around the trailing cursor and expand ui.rs layout tests.

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
