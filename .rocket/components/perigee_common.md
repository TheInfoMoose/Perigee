# perigee-common

## Data
- Defines `ConnectionProfile` (`src/models.rs`) and `RuntimeEnvironment` / `PlatformDistribution` (`src/env.rs`).

## Current Gaps & Tracked Work
- **`FEAT-0005` (High):** Profile persistence (`load_connection_profiles` / `save_connection_profiles`) is trapped inside `perigee-ui` (`cosmic-config`), leaving `perigee-cli` unable to list/add/connect saved profiles and leaving `ConnectionProfile::auto_reconnect` (`SessionState::Reconnecting`) unimplemented.
