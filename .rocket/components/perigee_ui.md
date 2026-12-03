# perigee-ui

## Interface
- Launcher grid, Add Desktop modal, and Trust & Identity settings drawer (`FEAT-0003`, complete).

## Current Gaps & Tracked Work
- **`FEAT-0004` (High):** `perigee-ui` still runs on the in-repo 8.5k-LOC CPU software rasterizer (`vendor/libcosmic`) and has **zero remote desktop viewport or input forwarding** — connecting a card decodes frames into RAM while keeping the user on the card grid.
- **`BUG-0073` (High):** `PerigeeApp::init` leaves `persistence_config: None` in production (discarding all user profiles on exit) and seeds two hardcoded fake workstations.
- **`BUG-0074` (Medium):** Audio checkboxes dispatch a no-op tab select, dropdowns and `Sort` are inert, active cards have no `Disconnect` menu item, and 10 of 11 Settings/Help drawer sections are empty shells.
