## Problem Description
Phase 13 review F7 (crates/perigee-channels/src/clipboard.rs:412-424): handle_remote_clipboard ignores format (_), allowing non-RGBA8 4-bpp formats to pass validation and inject wrong pixel channels. Reject format != "raw/rgba8" before calling backend.set_image().

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
