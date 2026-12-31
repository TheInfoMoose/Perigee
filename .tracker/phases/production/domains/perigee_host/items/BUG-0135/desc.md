## Problem Description
Phase 20 review Card 2: headless.rs:233-350 and host.rs:946-965 validate and print width/height/refresh_rate_hz on perigee-host virtual-display create without writing any mode/EDID attribute to vkms configfs.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
