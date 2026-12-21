## Problem Description
In packaging/linux/package-linux.sh:20, packaging/macos/package-macos.sh:17, and packaging/windows/package-windows.ps1:31, the first branch compares target/<TARGET>/release/perigee against target/release/perigee without checking that target/release/perigee-host also exists. A partial local cargo build -p perigee-cli --release causes all three scripts to exit with Compiled binaries not found despite a complete pair in target/<TARGET>/release/.

## Reproduction Steps
1. Inspect `crates/packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/packaging`
