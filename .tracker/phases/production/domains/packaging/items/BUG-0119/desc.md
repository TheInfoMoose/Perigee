## Problem Description
.github/workflows/ci.yml:51-128: lint-and-fmt runs Clippy only on ubuntu-latest while build-and-test (windows-latest, macos-latest) runs only cargo check and cargo test, leaving all cfg(target_os = windows) COM/DXGI/MF code and cfg(target_os = macos) objc2 code un-linted. Install clippy component in build-and-test and run cargo clippy --workspace --all-targets --locked -- -D warnings on windows-latest and macos-latest, fixing any newly surfaced warnings.

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
