## Problem Description
crates/perigee-tui/src/ui.rs:979-986 — estimate_wrapped_rows divides token_width.div_ceil(width) instead of stepping per-character/grapheme cell widths, underestimating wrapped rows for long contiguous double-width Unicode tokens (CJK/full-width/emoji) on odd inner widths (e.g. 85x24, inner_width=45) and clipping the bottom row of Local Node Key. Fix: step char/grapheme display widths against width when col + ch_width > width.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
