## Problem Description
Phase 19a F2 (new defect, plan): crates/perigee-host/src/backends/windows_worker.rs:649-657,916-977 drops OwnedDesktop immediately after SetThreadDesktop(hdesk); Win32 CloseDesktop fails with ERROR_BUSY while attached, leaking a new HDESK kernel handle on every input event at crates/perigee-host/src/host.rs:949. Cache the thread's owned HDESK and UOI_NAME in a thread_local!, skip SetThreadDesktop when desktop name is unchanged, close the prior owned HDESK after switching, and remove the redundant sync_thread_to_input_desktop() call at host.rs:1029-1037 before break.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
