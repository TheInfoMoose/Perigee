## Problem Description
Phase 14 review Card #7 (crates/perigee-ui/src/app.rs:1108; crates/perigee-ui/src/lib.rs:485-528; vendor/libcosmic/src/layout.rs:328-339, 1218-1231). Names >=25 chars overflow the 220px max-width portrait card (192px inner width) and 448px narrow viewport; test_profile_store_shared_with_cli_and_narrow_viewport_render only asserts width > 0.0. Fix: wrap/elide friendly_name in view_connection_grid() and assert text-box bounds inside card and viewport width.

## Reproduction Steps
1. Inspect `crates/perigee_ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_ui`
