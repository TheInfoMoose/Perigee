## Problem Description
In crates/perigee-host/src/windows_service.rs:102-108 and 172-180, service_control_handler only signals SHUTDOWN_TX on SERVICE_CONTROL_STOP/SHUTDOWN without reporting SERVICE_STOP_PENDING. run_service_lifecycle only calls report_state(StopPending) after run(bound).await has already finished, immediately followed by Stopped, so SCM sees SERVICE_RUNNING during actual daemon shutdown.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
