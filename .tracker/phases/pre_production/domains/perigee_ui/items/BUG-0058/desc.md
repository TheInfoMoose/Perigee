## Problem Description
crates/perigee-ui/src/drawers.rs:1018-1043: Asserts b.x + b.width <= content.x + content.width + 0.5 instead of accounting for CLASS_DRAWER_CONTENT's 14px right padding (allowing up to 14px / ~2 chars of inner overflow to pass) and filters only WidgetNode::Text inside Scrollable, hiding sibling header and Refresh button overflows.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
