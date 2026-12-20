## Problem Description
Phase 14 review Card #5 / Independent Finding #6 (crates/perigee-ui/src/app.rs:159-177, 300-322, 1410-1418; crates/perigee-ui/src/lib.rs:62-75). (a) Application::init runs legacy cosmic-config migration even when PERIGEE_CONFIG_DIR overrides the config dir, importing real ~/.config/cosmic profiles into isolated dirs; (b) init_in_config_dir(core, Some(dir)) binds profile_store to dir without calling app.session_controller.set_config_dir(dir); (c) headless_fixture_runner sets XDG_CONFIG_HOME but not PERIGEE_CONFIG_DIR. Fix: skip legacy migration when PERIGEE_CONFIG_DIR is explicitly set, bind session_controller.set_config_dir(dir) in init_in_config_dir, and isolate PERIGEE_CONFIG_DIR in perigee-ui tests.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
