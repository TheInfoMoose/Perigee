## Problem Description
Imported from roadmap step `STEP 21BA`: Statically link MSVC CRT (-C target-feature=+crt-static) for x86_64 and aarch64 Windows release builds in release.yml and enforce pure-PowerShell PE32+ import verification (Assert-StaticCrtImports) in package-windows.ps1 (BUG-0143)
- Step ID: `STEP 21BA`
- Command: `/goal`
- Roadmap order: 1
- Target files:
  - `.github/workflows/release.yml`
  - `packaging/windows/package-windows.ps1`

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
