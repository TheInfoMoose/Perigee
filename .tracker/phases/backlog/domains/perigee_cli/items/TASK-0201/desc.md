## Problem Description
Phase 14 review Card #8 (crates/perigee-cli/tests/loopback.rs:698-766). test_real_host_restart_auto_reconnect_resumes_video binds and spawns host_task2 before calling connect_with_reconnect_using, so reconnect succeeds on attempt 1 without testing failed retry + backoff across downtime. Fix: start connect_with_reconnect_using while the port is down and bind host_task2 after attempt 1 fails (Reconnecting { attempt: 2 }).

## Reproduction Steps
1. Inspect `crates/perigee_cli`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee_cli`
