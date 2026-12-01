## Problem Description
In crates/perigee-ui/src/drawers.rs:15,194-201,231-232,276,279, TRUST_TEXT_MAX_CHARS is fixed at 32. On viewports >= 529px (including 800x600 and 1440x900) all Trust & Identity widgets fit cleanly inside the 268px content pane, but on narrower viewports (448px..528px) CLASS_SETTINGS_DRAWER shrinks while CLASS_DRAWER_NAV stays 200px, causing 32-char size-13/size-12 lines to overflow perigee-drawer-content horizontally.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
