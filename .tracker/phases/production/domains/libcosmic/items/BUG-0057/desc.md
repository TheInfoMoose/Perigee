## Problem Description
vendor/libcosmic/src/layout.rs:986-1006,1298-1329: For viewport widths 200..447px, CLASS_DRAWER_NAV (200px, flex_shrink 0) + 12px gap + CLASS_DRAWER_CONTENT (min_size 180px) require 392px inside a drawer inner width of vw-56, pushing perigee-drawer-content past the drawer and viewport right edge (and below 200px drawer_w floors at 200px).

## Reproduction Steps
1. Inspect `vendor/libcosmic`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `vendor/libcosmic`
