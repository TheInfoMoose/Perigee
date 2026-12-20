//! `perigee-ui`: Graphical Client View & Message Loop (v2 - Native COSMIC Desktop & Cross-Platform)
//!
//! Implements the primary `libcosmic` / `iced` Application state engine (`cosmic::Application`),
//! desktop connection card grids, "Add Desktop" setup modal (matching the visual layout mockup with
//! global Connection/Credentials inputs and General, Display, Devices | Audio, and Folders tabs),
//! settings/help context drawers, frosted glass WGSL shader, and `cosmic-config` profile persistence.

pub mod app;
pub mod drawers;
pub mod modal;
pub mod session_controller;
pub mod shader;
pub mod trust;

pub use app::*;
pub use drawers::*;
pub use modal::*;
pub use session_controller::*;
pub use shader::*;
pub use trust::*;

use cosmic::Application;
use perigee_common::ConnectionProfile;

/// Schema version for `perigee-ui` persistent configuration in `cosmic-config`.
pub const CONFIG_VERSION: u64 = 1;

/// Configuration key used to persist saved `ConnectionProfile` records in `cosmic-config`.
pub const PROFILES_CONFIG_KEY: &str = "connection_profiles";

/// Configuration key used to persist favorite `ConnectionProfile` IDs in `cosmic-config`.
pub const FAVORITE_PROFILES_CONFIG_KEY: &str = "favorite_profile_ids";

/// Opens the `cosmic-config` store for `PerigeeApp::APP_ID` at `CONFIG_VERSION`.
pub fn open_ui_config() -> Result<cosmic_config::Config, cosmic_config::ConfigError> {
    cosmic_config::Config::new(PerigeeApp::APP_ID, CONFIG_VERSION)
}

/// Persists a slice of `ConnectionProfile` entries into the provided `cosmic-config` store.
pub fn save_connection_profiles(
    config: &cosmic_config::Config,
    profiles: &[ConnectionProfile],
) -> Result<(), cosmic_config::ConfigError> {
    config.set(PROFILES_CONFIG_KEY, &profiles)
}

/// Loads saved `ConnectionProfile` entries from the provided `cosmic-config` store.
pub fn load_connection_profiles(
    config: &cosmic_config::Config,
) -> Result<Vec<ConnectionProfile>, cosmic_config::ConfigError> {
    config.get(PROFILES_CONFIG_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::app::Core;
    use std::sync::Once;

    static INIT_XDG_CONFIG_HOME: Once = Once::new();

    pub(crate) fn ensure_workspace_xdg_config_home() {
        INIT_XDG_CONFIG_HOME.call_once(|| {
            let workspace_test_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("test-cosmic-config");
            let _ = std::fs::create_dir_all(&workspace_test_root);
            // SAFETY: Executed at most once across the test process via `std::sync::Once`
            // before any `cosmic-config` store is opened, preventing concurrent `setenv` races
            // while confining config writes to the workspace `target/test-cosmic-config` directory.
            unsafe {
                std::env::set_var("XDG_CONFIG_HOME", &workspace_test_root);
            }
        });
    }

    fn create_isolated_test_config(test_suffix: &str) -> cosmic_config::Config {
        ensure_workspace_xdg_config_home();
        let app_id = format!(
            "{}.test.{}.{}",
            PerigeeApp::APP_ID,
            test_suffix,
            uuid::Uuid::new_v4()
        );
        cosmic_config::Config::new(&app_id, CONFIG_VERSION)
            .expect("failed to create isolated cosmic-config instance")
    }

    fn cleanup_test_config(config: &cosmic_config::Config) {
        if let Some(app_dir) = config.base_dir().parent() {
            let _ = std::fs::remove_dir_all(app_dir);
        }
    }

    #[test]
    fn test_cosmic_config_profile_persistence_roundtrip() {
        let config = create_isolated_test_config("roundtrip");

        let default_ui_cfg = open_ui_config().expect("open_ui_config failed");
        assert_eq!(default_ui_cfg.app_id(), PerigeeApp::APP_ID);
        assert_eq!(default_ui_cfg.version(), CONFIG_VERSION);

        let profiles = vec![
            ConnectionProfile {
                id: String::from("prof-alpha"),
                friendly_name: String::from("COSMIC Workstation Alpha"),
                group_name: String::from("Group 1"),
                host_address: String::from("192.0.2.15:4433"),
                vpn_binding: Some(String::from("wg0")),
                auto_reconnect: true,
                admin_session_takeover: false,
                ask_credentials_on_connect: true,
                folder_shares: vec![String::from("/tmp/perigee-test")],
                enable_speaker_audio: true,
                enable_mic_passthrough: false,
            },
            ConnectionProfile {
                id: String::from("prof-beta"),
                friendly_name: String::from("Windows 11 Build Node"),
                group_name: String::from("Group 2"),
                host_address: String::from("192.0.2.16:4433"),
                vpn_binding: Some(String::from("tailscale0")),
                auto_reconnect: false,
                admin_session_takeover: true,
                ask_credentials_on_connect: false,
                folder_shares: Vec::new(),
                enable_speaker_audio: false,
                enable_mic_passthrough: true,
            },
        ];

        save_connection_profiles(&config, &profiles).expect("save_connection_profiles failed");
        let loaded = load_connection_profiles(&config).expect("load_connection_profiles failed");
        assert_eq!(loaded, profiles);

        cleanup_test_config(&config);
        cleanup_test_config(&default_ui_cfg);
    }

    #[test]
    fn test_app_profile_persistence_workflow() {
        let config = create_isolated_test_config("app_workflow");
        let (mut app, _) = PerigeeApp::new(Core::new());

        // Add a new profile via modal messages and mark it as favorite
        let _ = app.update(Message::OpenAddDesktopModal);
        let _ = app.update(Message::UpdateModalName("Arch Wayland Node".to_string()));
        let _ = app.update(Message::UpdateModalHost("192.0.2.17:4433".to_string()));
        let _ = app.update(Message::SelectModalVpn(VpnAdapterBinding::UniFiVpn));
        let _ = app.update(Message::SaveConnectionProfile);
        assert_eq!(app.connection_cards.len(), 3);
        let new_id = app.connection_cards[2].profile.id.clone();
        let _ = app.update(Message::ToggleFavorite(new_id));
        assert!(app.connection_cards[0].is_favorite);
        assert!(!app.connection_cards[1].is_favorite);
        assert!(app.connection_cards[2].is_favorite);

        // Persist profiles from app to cosmic-config
        app.save_profiles_to_config(&config)
            .expect("save_profiles_to_config failed");

        // Create a fresh app instance, clear its default cards, and restore from cosmic-config
        let (mut restored_app, _) = PerigeeApp::new(Core::new());
        restored_app.connection_cards.clear();
        let loaded = restored_app
            .load_profiles_from_config(&config)
            .expect("load_profiles_from_config failed");

        assert_eq!(loaded.len(), 3);
        assert_eq!(restored_app.connection_cards.len(), 3);
        assert!(restored_app.connection_cards[0].is_favorite);
        assert_eq!(
            restored_app.connection_cards[0].vpn_binding,
            VpnAdapterBinding::WireGuard(String::from("utun3"))
        );
        assert!(!restored_app.connection_cards[1].is_favorite);
        assert_eq!(
            restored_app.connection_cards[1].vpn_binding,
            VpnAdapterBinding::Tailscale
        );
        assert!(restored_app.connection_cards[2].is_favorite);
        assert_eq!(
            restored_app.connection_cards[2].profile.friendly_name,
            "Arch Wayland Node"
        );
        assert_eq!(
            restored_app.connection_cards[2].vpn_binding,
            VpnAdapterBinding::UniFiVpn
        );

        cleanup_test_config(&config);
    }

    #[test]
    fn test_cosmic_config_empty_and_missing_key_edge_cases() {
        let config = create_isolated_test_config("edge_cases");

        // Loading before any key is written must return ConfigError::Io (NotFound)
        let missing_res = load_connection_profiles(&config);
        assert!(missing_res.is_err());

        // Saving and loading an empty slice of profiles must round-trip cleanly
        save_connection_profiles(&config, &[]).expect("saving empty profile slice failed");
        let empty_loaded =
            load_connection_profiles(&config).expect("loading empty profile slice failed");
        assert!(empty_loaded.is_empty());

        cleanup_test_config(&config);
    }

    #[test]
    fn test_auto_persistence_on_profile_mutations() {
        let config = create_isolated_test_config("auto_persist");

        // Default PerigeeApp::new leaves persistence_config as None for deterministic unit tests
        let (default_app, _) = PerigeeApp::new(Core::new());
        assert!(default_app.persistence_config.is_none());
        assert_eq!(default_app.connection_cards.len(), 2);

        // Attach config via with_persistence_config (empty config preserves default 2 profiles)
        let mut app = default_app.with_persistence_config(config.clone());
        assert!(app.persistence_config.is_some());
        assert_eq!(app.connection_cards.len(), 2);

        // 1. Add a profile via modal -> automatically persisted to cosmic-config
        let _ = app.update(Message::OpenAddDesktopModal);
        let _ = app.update(Message::UpdateModalName("Fedora COSMIC Host".to_string()));
        let _ = app.update(Message::UpdateModalHost("192.0.2.18:4433".to_string()));
        let _ = app.update(Message::SelectModalVpn(VpnAdapterBinding::Tailscale));
        let _ = app.update(Message::SaveConnectionProfile);
        assert_eq!(app.connection_cards.len(), 3);

        let added_id = app.connection_cards[2].profile.id.clone();

        // 2. Toggle favorite on the new profile -> automatically persisted
        let _ = app.update(Message::ToggleFavorite(added_id.clone()));
        assert!(app.connection_cards[2].is_favorite);

        // 3. Duplicate the new profile -> automatically persisted
        let _ = app.update(Message::DuplicateConnection(added_id));
        assert_eq!(app.connection_cards.len(), 4);
        assert_eq!(
            app.connection_cards[3].profile.friendly_name,
            "Fedora COSMIC Host (Copy)"
        );

        // 4. Delete prof-2 -> automatically persisted
        let _ = app.update(Message::DeleteConnection("prof-2".to_string()));
        assert_eq!(app.connection_cards.len(), 3);

        // 5. Construct a brand new PerigeeApp with_persistence_config and verify it loads the 3 auto-persisted cards
        let (fresh_app, _) = PerigeeApp::new(Core::new());
        let restored = fresh_app.with_persistence_config(config.clone());
        assert_eq!(restored.connection_cards.len(), 3);
        assert_eq!(
            restored.connection_cards[0].profile.friendly_name,
            "macOS Workstation M3"
        );
        assert_eq!(
            restored.connection_cards[1].profile.friendly_name,
            "Fedora COSMIC Host"
        );
        assert!(restored.connection_cards[1].is_favorite);
        assert_eq!(
            restored.connection_cards[2].profile.friendly_name,
            "Fedora COSMIC Host (Copy)"
        );

        cleanup_test_config(&config);
    }

    fn create_isolated_profile_store_dir(test_suffix: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "perigee-ui-profile-store-{test_suffix}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_production_init_boots_empty_without_demo_cards_and_persists_to_profile_store() {
        let dir = create_isolated_profile_store_dir("prod_init");
        let store = perigee_common::ProfileStore::in_config_dir(&dir);

        let (mut app, _) = PerigeeApp::init_in_config_dir(Core::new(), Some(dir.clone()));
        assert!(app.connection_cards.is_empty());
        assert!(app.profile_store.is_some());
        assert!(
            !store.exists(),
            "empty production init must not create profiles.json on disk"
        );
        let initial_grid_text = app.view_connection_grid().collect_text();
        assert!(
            !initial_grid_text
                .iter()
                .any(|t| t == "macOS Workstation M3")
        );
        assert!(
            !initial_grid_text
                .iter()
                .any(|t| t == "Wayland Arch Build Box")
        );

        // 1. Add a profile via modal -> persists to profiles.json
        let _ = app.update(Message::OpenAddDesktopModal);
        let _ = app.update(Message::UpdateModalName("Wayland Studio Node".to_string()));
        let _ = app.update(Message::UpdateModalHost("192.0.2.21:4433".to_string()));
        let _ = app.update(Message::SelectModalVpn(VpnAdapterBinding::Tailscale));
        let _ = app.update(Message::SaveConnectionProfile);
        assert_eq!(app.connection_cards.len(), 1);
        assert!(store.exists());
        let first_id = app.connection_cards[0].profile.id.clone();

        // 2. Toggle favorite -> persists
        let _ = app.update(Message::ToggleFavorite(first_id.clone()));
        assert!(app.connection_cards[0].is_favorite);

        // 3. Duplicate -> persists
        let _ = app.update(Message::DuplicateConnection(first_id.clone()));
        assert_eq!(app.connection_cards.len(), 2);
        assert_eq!(
            app.connection_cards[1].profile.friendly_name,
            "Wayland Studio Node (Copy)"
        );

        // 4. Add a second distinct profile and delete the original -> persists
        let _ = app.update(Message::OpenAddDesktopModal);
        let _ = app.update(Message::UpdateModalName("Linux Render Box".to_string()));
        let _ = app.update(Message::UpdateModalHost("192.0.2.22:4433".to_string()));
        let _ = app.update(Message::SaveConnectionProfile);
        assert_eq!(app.connection_cards.len(), 3);

        let _ = app.update(Message::DeleteConnection(first_id));
        assert_eq!(app.connection_cards.len(), 2);

        // 5. Boot a fresh production instance on the same config dir
        let (restored, _) = PerigeeApp::init_in_config_dir(Core::new(), Some(dir.clone()));
        let on_disk = store.load().expect("ProfileStore::load should succeed");

        assert_eq!(restored.connection_cards.len(), 2);
        assert_eq!(on_disk.profiles.len(), 2);
        assert_eq!(
            restored.connection_cards[0].profile, on_disk.profiles[0],
            "first card must match profiles.json"
        );
        assert_eq!(
            restored.connection_cards[1].profile, on_disk.profiles[1],
            "second card must match profiles.json"
        );
        assert_eq!(
            restored.connection_cards[0].profile.friendly_name,
            "Wayland Studio Node (Copy)"
        );
        assert!(restored.connection_cards[0].is_favorite);
        assert_eq!(
            restored.connection_cards[1].profile.friendly_name,
            "Linux Render Box"
        );
        assert!(!restored.connection_cards[1].is_favorite);
        assert_eq!(
            on_disk.favorite_ids,
            vec![restored.connection_cards[0].profile.id.clone()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_profile_store_shared_with_cli_and_narrow_viewport_render() {
        let dir = create_isolated_profile_store_dir("shared_cli_narrow");
        let store = perigee_common::ProfileStore::in_config_dir(&dir);

        // Empty-grid render & layout at 1440x900 and 448x600
        let (mut empty_app, _) = PerigeeApp::init_in_config_dir(Core::new(), Some(dir.clone()));
        assert!(empty_app.connection_cards.is_empty());
        for (w, h) in [(1440_u32, 900_u32), (448_u32, 600_u32)] {
            let _ = empty_app.on_resize(w, h);
            let boxes = cosmic::layout::compute_layout(&empty_app.view(), w as f32, h as f32);
            let root = boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_ROOT_SHELL))
                .expect("empty view must contain root shell layout box");
            assert!(root.width > 0.0 && root.height > 0.0);
            let group = boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_GROUP_SECTION))
                .expect("empty view must contain group section layout box");
            assert!(group.width > 0.0 && group.height > 0.0);
        }

        // Write a long-named profile via shared ProfileStore (as `perigee profile add` does)
        let long_name = "Production Wayland Render Workstation Primary Node 01";
        let cli_profile = ConnectionProfile {
            id: String::from("prof-cli-long-01"),
            friendly_name: String::from(long_name),
            group_name: String::from("Group 1"),
            host_address: String::from("192.0.2.30:4433"),
            vpn_binding: Some(String::from("wg0")),
            ..Default::default()
        };
        store
            .upsert(cli_profile.clone())
            .expect("ProfileStore::upsert should succeed");

        let (mut loaded_app, _) = PerigeeApp::init_in_config_dir(Core::new(), Some(dir.clone()));
        assert_eq!(loaded_app.connection_cards.len(), 1);
        assert_eq!(loaded_app.connection_cards[0].profile, cli_profile);

        let grid_text = loaded_app.view_connection_grid().collect_text();
        assert!(
            grid_text.iter().any(|t| t == long_name),
            "long-named CLI profile must be visible in view_connection_grid()"
        );

        for (w, h) in [(1440_u32, 900_u32), (448_u32, 600_u32)] {
            let _ = loaded_app.on_resize(w, h);
            let boxes = cosmic::layout::compute_layout(&loaded_app.view(), w as f32, h as f32);
            let root = boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_ROOT_SHELL))
                .expect("loaded view must contain root shell layout box");
            assert!(root.width > 0.0 && root.height > 0.0);
            let group = boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_GROUP_SECTION))
                .expect("loaded view must contain group section layout box");
            assert!(group.width > 0.0 && group.height > 0.0);
            let card = boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_CONNECTION_CARD))
                .expect("loaded view must contain connection card layout box");
            assert!(card.width > 0.0 && card.height > 0.0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_migrate_legacy_cosmic_config_to_profile_store() {
        let config = create_isolated_test_config("migrate_legacy");
        let dir = create_isolated_profile_store_dir("migrate_legacy");
        let store = perigee_common::ProfileStore::in_config_dir(&dir);

        let legacy_profiles = vec![
            ConnectionProfile {
                id: String::from("prof-legacy-1"),
                friendly_name: String::from("Legacy Studio Mac"),
                group_name: String::from("Group 1"),
                host_address: String::from("192.0.2.41:4433"),
                vpn_binding: Some(String::from("utun3")),
                ..Default::default()
            },
            ConnectionProfile {
                id: String::from("prof-legacy-2"),
                friendly_name: String::from("Legacy Wayland Host"),
                group_name: String::from("Group 1"),
                host_address: String::from("192.0.2.42:4433"),
                vpn_binding: Some(String::from("tailscale0")),
                ..Default::default()
            },
        ];
        save_connection_profiles(&config, &legacy_profiles)
            .expect("saving legacy profiles to cosmic-config failed");
        config
            .set(
                FAVORITE_PROFILES_CONFIG_KEY,
                &vec![String::from("prof-legacy-2")],
            )
            .expect("saving legacy favorites to cosmic-config failed");

        let (mut app, _) = PerigeeApp::init_in_config_dir(Core::new(), Some(dir.clone()));
        assert!(app.connection_cards.is_empty());
        assert!(!store.exists());

        assert!(
            app.migrate_legacy_cosmic_config_to_store(&config),
            "first migration must populate profiles.json and return true"
        );
        assert!(store.exists());
        assert_eq!(app.connection_cards.len(), 2);
        assert!(!app.connection_cards[0].is_favorite);
        assert!(app.connection_cards[1].is_favorite);

        let migrated = store.load().expect("load after migration should succeed");
        assert_eq!(migrated.profiles, legacy_profiles);
        assert_eq!(migrated.favorite_ids, vec![String::from("prof-legacy-2")]);

        // Subsequent edits to ProfileStore must not be overwritten by a second migration call
        let added_later = ConnectionProfile {
            id: String::from("prof-post-migration"),
            friendly_name: String::from("Post Migration Box"),
            group_name: String::from("Group 1"),
            host_address: String::from("192.0.2.43:4433"),
            ..Default::default()
        };
        store
            .upsert(added_later.clone())
            .expect("post-migration upsert should succeed");

        assert!(
            !app.migrate_legacy_cosmic_config_to_store(&config),
            "second migration call must return false once profiles.json exists"
        );
        let after_second = store.load().expect("load after second migration call");
        assert_eq!(after_second.profiles.len(), 3);
        assert_eq!(after_second.profiles[2], added_later);

        cleanup_test_config(&config);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
