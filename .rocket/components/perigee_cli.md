# perigee-cli

## Interface
- Ships the `perigee` binary (`connect`, `pair`, `identity`, `trust`, `host`) and end-to-end `tests/loopback.rs` integration tests.

## Current Gaps & Tracked Work
- **`BUG-0070` (Critical):** `run_connect_window` (`src/main.rs:201-292`) does not wire `session.input_tx` into `run_viewer_window`.
- **`BUG-0028` & `BUG-0067` (High):** `tests/loopback.rs` triggers live OS input injection (`CGEventPost`/`SendInput`) and fails `test_real_host_and_client_av1_roundtrip` on macOS and Windows.
- **`FEAT-0005` & `FEAT-0007` (High):** Missing `perigee profile` subcommands / saved-profile `connect` and `perigee ls|push|pull` file transfer subcommands.
