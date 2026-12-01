## Problem Description
crates/perigee-ui/src/drawers.rs:174-179,204-212,347-349: Settings/Help drawer header text (size 16) is unwrapped ('Settings: Trust & Identity' overflows inner width <=528px and outer edge <=500px; 'Settings: Resolution | Scaling' exceeds inner width even at 1440px and outer edge <=536px; Help headers overflow <=484px/<=456px), and the Trust 'Node Identity' + 'Refresh' row (193.42px fixed) overflows inner width <=489px and outer edge <=461px (clipping Refresh under Scrollable Overflow::Hidden at 448px).

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
