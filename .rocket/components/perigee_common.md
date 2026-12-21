# perigee-common

## Data
- Defines `ConnectionProfile` (`src/models.rs`), atomic `ProfileStore` persistence (`src/store.rs`), and `RuntimeEnvironment` / `PlatformDistribution` (`src/env.rs`).

## Current Gaps & Tracked Work
- **`FEAT-0005` / `BUG-0091` / `BUG-0093`:** Frontend-agnostic `ProfileStore` (`profiles.json`) is shared across CLI and planned TUI; remaining Phase 15 polish aligns `save`/`upsert` `friendly_name` uniqueness, ID trimming, and `import_json` favorite remapping.
