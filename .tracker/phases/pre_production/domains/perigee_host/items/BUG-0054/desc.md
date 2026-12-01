## Problem Description
In crates/perigee-host/src/windows_service.rs:216-267, reporting ServiceLifecycleState::Stopped does not clear SCM_STATUS_STATE or set stop_pending_reported = true before service_main returns. If bind_host or run_host exits on an error while a SERVICE_CONTROL_STOP/SHUTDOWN callback is in flight, service_control_handler can acquire SCM_STATUS_STATE after Stopped and send SetServiceStatus(SERVICE_STOP_PENDING) after SERVICE_STOPPED.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
