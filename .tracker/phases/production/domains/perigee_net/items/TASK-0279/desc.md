## Problem Description
Imported from roadmap step `STEP 22D`: Add unified default_host_config_dir (D6), atomic reload-on-write TrustedKeys, and perigee-net zero-hex pairing engine (PakeTicketRecord, OsAuthenticator, OsLoginRateLimiter, HostPairingService, PakePairingWindow, pair_with_code, begin_os_enrollment)
- Step ID: `STEP 22D`
- Command: `/boost`
- Roadmap order: 4
- Target files:
  - `crates/perigee-net/src/{identity.rs`
  - `trust.rs`
  - `pairing.rs`
  - `lib.rs}`

## Reproduction Steps
1. Inspect `crates/perigee-net`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-net`
