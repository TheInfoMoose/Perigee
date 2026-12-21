## Problem Description
GitHub Actions Test (macos-latest) failed compiling crates/perigee-host/src/backends/macos.rs:285-286 with error[E0425]: cannot find type MTLPixelFormat in crate objc2_metal and cannot find type CAMetalLayer in crate objc2_quartz_core. Root Cargo.toml declares objc2-metal and objc2-quartz-core with default-features = false, features = ["std"] without enabling the MTLPixelFormat and CAMetalLayer features (and verify objc2-core-foundation/objc2-foundation/objc2-core-graphics feature completeness for macos.rs).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
