# Phase 10b review

Range: `3a9d8b58bde7447c90369cd73426b90ecea8d379..f823c365526aa144c0842f74eb403f0f922e3203`

## Independent pass

Zero findings.

### What was traced
- [`crates/perigee-host/src/backends/broker.rs`](file:///srv/devshare/Perigee/crates/perigee-host/src/backends/broker.rs):
  - `adopt_systemd_listener`: verifies `LISTEN_FDS == Some("1")` and `LISTEN_PID` matches `current_pid`, reads descriptor flags via `fcntl(F_GETFD)`, sets `FD_CLOEXEC` via `fcntl(F_SETFD, flags | FD_CLOEXEC)` with proper error propagation, and wraps `fd` via `UnixListener::from_raw_fd`. Confirmed all `unsafe` blocks have `// SAFETY:` comments, `WorkerCommand::build_with_mode` clears env (`env_clear()`), and sibling `from_raw_fd` sites (`broker.rs:280` with `MSG_CMSG_CLOEXEC`, `wayland_shm.rs:66` with `EFD_CLOEXEC`) already set close-on-exec.
  - `test_adopt_systemd_listener_sets_fd_cloexec`: tests initial cleared `FD_CLOEXEC` on `dup()`ed FD, mismatched `LISTEN_PID` no-op, `LISTEN_FDS != "1"` no-op, and successful adoption setting `FD_CLOEXEC` without mutating process environment variables.
  - `test_broker_rejects_when_max_concurrent_workers_reached`: tests saturation at `MAX_BROKER_CONCURRENT_WORKERS` (4), verifies 5th request fails with `"too many active workers"`, drops active workers and joins handlers, and verifies slot release by spawning a new worker afterward. No race conditions detected.
- [`packaging/linux/perigee-capture-broker.socket`](file:///srv/devshare/Perigee/packaging/linux/perigee-capture-broker.socket):
  - `DirectoryMode=0750` -> `0755` allows non-root `User=perigee` to traverse systemd-created `root:root` `/run/perigee/` while keeping the socket inode restricted to `perigee:perigee` (`0660`).
- [`packaging/linux/perigee-host.service`](file:///srv/devshare/Perigee/packaging/linux/perigee-host.service):
  - Added `AF_NETLINK` to `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK`, required for `getifaddrs(3)` (`NETLINK_ROUTE`) interface discovery on Linux.
- Sensitive data check across all 3 changed files: none found.
- Verification run: `cargo fmt --all -- --check`, `cargo clippy -p perigee-host --all-targets --locked -- -D warnings`, and `cargo test -p perigee-host --all-targets --locked -- broker` (9 passed, 0 failed).

### What was not checked
- Live systemd activation of `perigee-capture-broker.socket`, `perigee-capture-broker.service`, and `perigee-host.service` on a Linux host (requires root/systemd runtime).
- Full workspace `cargo test --workspace --locked` outside the `perigee-host` broker suite.

<!-- SEALED: Independent pass locked -->

## Contract pass

- **STEP 10BA (`TASK-0152`, `a879907`)**: All `Contract & Behavior`, `Must still work`, `SCOPE_LOCK`, and `Tests` requirements met. `adopt_systemd_listener` cleanly checks `LISTEN_FDS`/`LISTEN_PID`, sets `FD_CLOEXEC` with error propagation and `// SAFETY:` comments, and is covered by `test_adopt_systemd_listener_sets_fd_cloexec` alongside `test_broker_rejects_when_max_concurrent_workers_reached`. Advances `BUG-0045` and `TASK-0151`.
- **STEP 10BB (`TASK-0153`, `7837ccc`)**: All `Contract & Behavior`, `Must still work`, and `SCOPE_LOCK` requirements met. `perigee-capture-broker.socket` sets `DirectoryMode=0755` (keeping `SocketUser=perigee`, `SocketGroup=perigee`, `SocketMode=0660`), and `perigee-host.service` adds `AF_NETLINK` to `RestrictAddressFamilies` (preserving `CAP_NET_RAW` and `DeviceAllow` directives). Advances `BUG-0044` and `BUG-0046`.
- **Unrequested changes / deviations / deferrals / amendments**: None.
- **Independent findings origin**: N/A (zero findings).
- **Items ready to close on approval**: `BUG-0044`, `BUG-0045`, `BUG-0046`, `TASK-0151` (`TASK-0100` remains open pending `[USER] 10E` live COSMIC verification).

## Handoff

- **Verdict**: PASS — Phase 10b (`STEP 10BA`–`STEP 10BB`) met all contracts with zero findings, zero deferrals, and zero amendments.
- **New findings**: None.
- **Ready to close**: `BUG-0044`, `BUG-0045`, `BUG-0046`, `TASK-0151`.
- **Deferred steps to re-split**: None.
- **Next action / user decision**:
  1. Run `[USER] 10E` (live COSMIC verification of hardened `perigee-host.service` + `perigee-capture-broker.socket`, `CapEff` check, and multi-monitor `--codec raw` pointer bounds), after which `TASK-0100` can be closed.
  2. Triage remaining open/pending backlog (`BUG-0010`, `BUG-0011`, `BUG-0017`, `TASK-0067`, `FEAT-0003`, etc.) in the next `phase-plan` session.
