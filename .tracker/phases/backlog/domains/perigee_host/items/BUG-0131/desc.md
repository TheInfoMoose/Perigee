## Problem Description
Phase 19a F4 (new defect, coder): crates/perigee-host/src/backends/windows_worker.rs:843-866 passes hStdError: HANDLE::default() (NULL) with STARTF_USESTDHANDLES, silently discarding capture-worker tracing diagnostics in service mode, and sets bInheritHandles: true without STARTUPINFOEXW + PROC_THREAD_ATTRIBUTE_HANDLE_LIST, allowing concurrent worker pipe handles to leak into child processes.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
