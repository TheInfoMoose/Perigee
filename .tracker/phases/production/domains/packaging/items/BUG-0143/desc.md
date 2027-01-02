## Problem Description
On a clean Windows 11 Pro VM without VC++ Redistributable pre-installed, both perigee-host.exe and perigee.exe exit immediately with 0xC0000135 (STATUS_DLL_NOT_FOUND for VCRUNTIME140.dll), and the MSI PerigeeHost service fails to start (SCM Event 7009/7000). Confirmed via objdump -p PE import table. Fix: set CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static" and CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static" in .github/workflows/release.yml and verify VCRUNTIME140.dll is absent from PE imports.

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
