## Problem Description
crates/perigee-tui/src/ui.rs:559-566,672-679,737-757,799-806: (1) modal [ERR] clamping budgets err_rows * inner_width - 6 without accounting for Paragraph word-boundary wrapping, so long multi-word errors can wrap onto an extra line and clip the error tail or hint; (2) render_trust_manager_modal leaves entry.label unclamped in Pinned Hosts so host labels >35 chars at 60x18 push display_key off the right edge.

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
