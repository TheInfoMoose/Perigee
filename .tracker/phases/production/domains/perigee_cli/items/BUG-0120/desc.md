## Problem Description
crates/perigee-tui/src/ui.rs:135-139,206-285,287-346: narrow 60x18 allocates details_height = 4 (2 inner rows) and clips line 3 (Key:); wide 84x18..21 writes 11 wrapped lines into 7 inner rows, clipping Auto-Reconnect, VPN, and Local Node Key. Compact narrow/wide details layouts so all key fields stay visible at 60x18 and 84x18.

## Reproduction Steps
1. Inspect `crates/perigee-cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-cli`
