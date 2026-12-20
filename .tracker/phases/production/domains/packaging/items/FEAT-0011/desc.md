## Problem Description
Requirement `R9` (`docs/audit/11-traceability.md:16`, `13-evaluation.md:114, 139`) specifies shipping two linked applications:
1. Full `perigee` suite (GUI + CLI + client viewer + embedded host).
2. Lightweight `perigee-host` destination package (daemon + permissions/service setup CLI only, without GUI dependencies).

Currently `packaging/linux/package-linux.sh`, `packaging/macos/package-macos.sh`, and `packaging/windows/{package-windows.ps1,perigee.wxs}` only build a single monolithic bundle containing `perigee-ui`, `perigee-host`, and `perigee`. Split packaging across Linux, macOS, and Windows to emit dedicated `perigee-host` artifacts and add `perigee-host service install|uninstall|status` + `check-permissions` onboarding subcommands.

## Reproduction Steps
1. Inspect `packaging`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `packaging`
