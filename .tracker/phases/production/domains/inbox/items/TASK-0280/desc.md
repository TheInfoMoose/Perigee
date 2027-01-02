## Problem Description
Imported from roadmap step `STEP 22E`: Implement perigee-host OS auth (Win32LogonAuthenticator via LogonUserW, Linux dlopen("libpam.so.0") PamAuthenticator, LinuxBrokerOsAuthenticator) and CaptureBroker AUTH RPC with CAP_DAC_READ_SEARCH (Carbon escalation candidate)
- Step ID: `STEP 22E`
- Command: `/boost`
- Roadmap order: 5
- Target files:
  - `crates/perigee-host/src/{auth.rs`
  - `backends/broker.rs`
  - `lib.rs}`
  - `packaging/linux/perigee-capture-broker.service`
  - `.rocket/components/perigee_host.toml`

## Reproduction Steps
1. Inspect `.tracker`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `.tracker`
