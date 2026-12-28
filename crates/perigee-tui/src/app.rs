//! Non-blocking TUI application state machine for saved connections, search, and favorites.
//!
//! Uses strictly standard (non-Vim) keybindings and filters out `KeyEventKind::Release` events
//! for Windows `crossterm` parity.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use perigee_client::canonical_target;
use perigee_common::{ConnectionProfile, ProfileCatalog, ProfileStore};
use perigee_net::{
    IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NodeIdentity, TrustedKey, TrustedKeys,
};

const PAGE_STEP: usize = 10;

/// Active keyboard focus region when no modal dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusArea {
    ProfileList,
    Search,
}

/// Severity/category of the footer status banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Ok,
    Warn,
    Error,
}

/// User-facing status banner shown in the TUI footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBanner {
    pub kind: StatusKind,
    pub message: String,
}

/// Outcome returned after a live viewport session finishes and control returns to the TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutcome {
    DisconnectedByUser,
    HostDisconnected { reason: String },
    Failed { error: String },
}

/// Side-effect action emitted by [`TuiApp::handle_key`] for the outer event loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiAction {
    None,
    Quit,
    Connect(ConnectionProfile),
}

/// Core state machine for the Perigee terminal UI.
pub struct TuiApp {
    config_dir: PathBuf,
    profile_store: ProfileStore,
    catalog: ProfileCatalog,
    local_node_key_hex: String,
    known_hosts: TrustedKeys,
    focus: FocusArea,
    search_query: String,
    favorites_only: bool,
    selected_index: usize,
    status: StatusBanner,
}

impl TuiApp {
    /// Loads saved profiles, local Ed25519 node identity, and `known_hosts` from `config_dir`.
    pub fn load(config_dir: PathBuf) -> Result<Self> {
        let profile_store = ProfileStore::in_config_dir(&config_dir);
        let catalog = profile_store
            .load()
            .context("failed to load connection profile catalog")?;
        let identity = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
            .context("failed to load or create local node identity")?;
        let local_node_key_hex = identity.public_key_hex();
        let known_hosts = TrustedKeys::load(config_dir.join(KNOWN_HOSTS_FILE_NAME))
            .context("failed to load known_hosts trust store")?;

        let count = catalog.profiles.len();
        let status = StatusBanner {
            kind: StatusKind::Info,
            message: if count == 0 {
                String::from("No saved connections yet. Press N to add a connection.")
            } else {
                format!("Loaded {count} saved connection(s). Press Enter to connect.")
            },
        };

        Ok(Self {
            config_dir,
            profile_store,
            catalog,
            local_node_key_hex,
            known_hosts,
            focus: FocusArea::ProfileList,
            search_query: String::new(),
            favorites_only: false,
            selected_index: 0,
            status,
        })
    }

    /// Reloads [`ProfileCatalog`] and [`TrustedKeys`] from disk and clamps the selection index.
    pub fn reload(&mut self) -> Result<()> {
        self.catalog = self
            .profile_store
            .load()
            .context("failed to reload connection profile catalog")?;
        self.known_hosts = TrustedKeys::load(self.config_dir.join(KNOWN_HOSTS_FILE_NAME))
            .context("failed to reload known_hosts trust store")?;
        self.clamp_selection();
        Ok(())
    }

    /// Returns profiles matching `favorites_only` and `search_query`, sorted with favorites first
    /// and deterministic case-insensitive `friendly_name` order.
    pub fn visible_profiles(&self) -> Vec<&ConnectionProfile> {
        let needle = self.search_query.trim().to_lowercase();
        let mut profiles: Vec<&ConnectionProfile> = self
            .catalog
            .profiles
            .iter()
            .filter(|profile| {
                if self.favorites_only && !self.is_favorite(&profile.id) {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                profile.friendly_name.to_lowercase().contains(&needle)
                    || profile.host_address.to_lowercase().contains(&needle)
                    || profile.group_name.to_lowercase().contains(&needle)
            })
            .collect();

        profiles.sort_by(|a, b| {
            let a_fav = self.is_favorite(&a.id);
            let b_fav = self.is_favorite(&b.id);
            b_fav
                .cmp(&a_fav)
                .then_with(|| {
                    a.friendly_name
                        .to_lowercase()
                        .cmp(&b.friendly_name.to_lowercase())
                })
                .then_with(|| a.friendly_name.cmp(&b.friendly_name))
                .then_with(|| a.id.cmp(&b.id))
        });

        profiles
    }

    /// Returns the currently highlighted profile, if any.
    pub fn selected_profile(&self) -> Option<&ConnectionProfile> {
        let visible = self.visible_profiles();
        visible.get(self.selected_index).copied()
    }

    /// Returns `true` when `profile_id` is marked as a favorite.
    pub fn is_favorite(&self, profile_id: &str) -> bool {
        let trimmed = profile_id.trim();
        self.catalog
            .favorite_ids
            .iter()
            .any(|fav| fav.trim() == trimmed)
    }

    /// Looks up the pinned `known_hosts` key for `host_address` using canonical target matching.
    pub fn pinned_key_for_host(&self, host_address: &str) -> Option<TrustedKey> {
        let canonical = canonical_target(host_address).ok()?;
        self.known_hosts.find_by_label(&canonical)
    }

    /// Processes a single terminal key event using strictly standard (non-Vim) bindings.
    ///
    /// Immediately ignores [`KeyEventKind::Release`] events for Windows `crossterm` parity.
    pub fn handle_key(&mut self, key: KeyEvent) -> TuiAction {
        if key.kind == KeyEventKind::Release {
            return TuiAction::None;
        }

        // Global quit chord.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return TuiAction::Quit;
        }

        match self.focus {
            FocusArea::ProfileList => self.handle_profile_list_key(key),
            FocusArea::Search => self.handle_search_key(key),
        }
    }

    /// Updates the footer status banner from a completed viewport [`SessionOutcome`].
    pub fn apply_session_outcome(&mut self, profile_name: &str, outcome: SessionOutcome) {
        self.status = match outcome {
            SessionOutcome::DisconnectedByUser => StatusBanner {
                kind: StatusKind::Info,
                message: format!("Disconnected from {profile_name}."),
            },
            SessionOutcome::HostDisconnected { reason } => StatusBanner {
                kind: StatusKind::Warn,
                message: format!("Host {profile_name} disconnected: {reason}"),
            },
            SessionOutcome::Failed { error } => StatusBanner {
                kind: StatusKind::Error,
                message: format!("Connection to {profile_name} failed: {error}"),
            },
        };
    }

    /// Returns the active focus area.
    pub fn focus(&self) -> FocusArea {
        self.focus
    }

    /// Returns the current search filter query.
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Returns `true` when filtering to favorite profiles only.
    pub fn favorites_only(&self) -> bool {
        self.favorites_only
    }

    /// Returns the currently selected row index within [`Self::visible_profiles`].
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns the total number of saved profiles before filtering.
    pub fn total_profile_count(&self) -> usize {
        self.catalog.profiles.len()
    }

    /// Returns the current footer status banner.
    pub fn status(&self) -> &StatusBanner {
        &self.status
    }

    /// Returns the local Ed25519 node public key as 64 lowercase hex characters.
    pub fn local_node_key_hex(&self) -> &str {
        &self.local_node_key_hex
    }

    /// Returns all currently loaded `known_hosts` trust entries.
    pub fn known_hosts_entries(&self) -> Vec<TrustedKey> {
        self.known_hosts.entries()
    }

    /// Returns the active configuration directory path.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    fn handle_profile_list_key(&mut self, key: KeyEvent) -> TuiAction {
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !has_ctrl && !has_alt;

        match key.code {
            KeyCode::Up => {
                self.selected_index = self.selected_index.saturating_sub(1);
                TuiAction::None
            }
            KeyCode::Down => {
                let len = self.visible_profiles().len();
                if len > 0 {
                    self.selected_index = (self.selected_index + 1).min(len - 1);
                }
                TuiAction::None
            }
            KeyCode::Home => {
                self.selected_index = 0;
                TuiAction::None
            }
            KeyCode::End => {
                let len = self.visible_profiles().len();
                self.selected_index = len.saturating_sub(1);
                TuiAction::None
            }
            KeyCode::PageUp => {
                self.selected_index = self.selected_index.saturating_sub(PAGE_STEP);
                TuiAction::None
            }
            KeyCode::PageDown => {
                let len = self.visible_profiles().len();
                if len > 0 {
                    self.selected_index = (self.selected_index + PAGE_STEP).min(len - 1);
                }
                TuiAction::None
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = FocusArea::Search;
                TuiAction::None
            }
            KeyCode::Char('/') if no_ctrl_alt => {
                self.focus = FocusArea::Search;
                TuiAction::None
            }
            KeyCode::Char('f' | 'F') if has_ctrl && !has_alt => {
                self.focus = FocusArea::Search;
                TuiAction::None
            }
            KeyCode::Enter => {
                if let Some(profile) = self.selected_profile().cloned() {
                    TuiAction::Connect(profile)
                } else {
                    self.status = StatusBanner {
                        kind: StatusKind::Warn,
                        message: String::from("No connection selected. Press N to add one."),
                    };
                    TuiAction::None
                }
            }
            KeyCode::Char(' ') | KeyCode::Char('f' | 'F') if no_ctrl_alt => {
                self.toggle_selected_favorite();
                TuiAction::None
            }
            KeyCode::Char('s' | 'S') if !has_alt => {
                self.favorites_only = !self.favorites_only;
                self.clamp_selection();
                self.status = StatusBanner {
                    kind: StatusKind::Info,
                    message: if self.favorites_only {
                        String::from("Showing favorite connections only.")
                    } else {
                        String::from("Showing all saved connections.")
                    },
                };
                TuiAction::None
            }
            KeyCode::Char('r' | 'R') if no_ctrl_alt => {
                self.reload_with_status();
                TuiAction::None
            }
            KeyCode::F(5) => {
                self.reload_with_status();
                TuiAction::None
            }
            KeyCode::Esc => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.clamp_selection();
                    self.status = StatusBanner {
                        kind: StatusKind::Info,
                        message: String::from("Cleared search filter."),
                    };
                    TuiAction::None
                } else {
                    TuiAction::Quit
                }
            }
            KeyCode::Char('q' | 'Q') if no_ctrl_alt => TuiAction::Quit,
            _ => TuiAction::None,
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) -> TuiAction {
        let no_ctrl_alt = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

        match key.code {
            KeyCode::Char(ch) if no_ctrl_alt => {
                self.search_query.push(ch);
                self.selected_index = 0;
                TuiAction::None
            }
            KeyCode::Backspace => {
                self.search_query.pop();
                self.clamp_selection();
                TuiAction::None
            }
            KeyCode::Esc => {
                self.search_query.clear();
                self.focus = FocusArea::ProfileList;
                self.clamp_selection();
                TuiAction::None
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab | KeyCode::Down => {
                self.focus = FocusArea::ProfileList;
                self.clamp_selection();
                TuiAction::None
            }
            _ => TuiAction::None,
        }
    }

    fn toggle_selected_favorite(&mut self) {
        let Some(profile) = self.selected_profile().cloned() else {
            self.status = StatusBanner {
                kind: StatusKind::Warn,
                message: String::from("No connection selected."),
            };
            return;
        };

        let next_state = !self.is_favorite(&profile.id);
        match self.profile_store.set_favorite(&profile.id, next_state) {
            Ok(_) => {
                if let Err(err) = self.reload() {
                    self.status = StatusBanner {
                        kind: StatusKind::Error,
                        message: format!("Saved favorite state, but reload failed: {err}"),
                    };
                    return;
                }
                if let Some(new_idx) = self
                    .visible_profiles()
                    .iter()
                    .position(|candidate| candidate.id == profile.id)
                {
                    self.selected_index = new_idx;
                }
                self.status = StatusBanner {
                    kind: StatusKind::Ok,
                    message: if next_state {
                        format!("Pinned '{}' to favorites.", profile.friendly_name)
                    } else {
                        format!("Removed '{}' from favorites.", profile.friendly_name)
                    },
                };
            }
            Err(err) => {
                self.status = StatusBanner {
                    kind: StatusKind::Error,
                    message: format!("Failed to update favorite: {err}"),
                };
            }
        }
    }

    fn reload_with_status(&mut self) {
        match self.reload() {
            Ok(()) => {
                self.status = StatusBanner {
                    kind: StatusKind::Ok,
                    message: format!(
                        "Reloaded {} connection(s) and {} known host(s).",
                        self.catalog.profiles.len(),
                        self.known_hosts.entries().len()
                    ),
                };
            }
            Err(err) => {
                self.status = StatusBanner {
                    kind: StatusKind::Error,
                    message: format!("Reload failed: {err}"),
                };
            }
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_profiles().len();
        if len == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= len {
            self.selected_index = len - 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn release(code: KeyCode) -> KeyEvent {
        KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release)
    }

    fn make_profile(id: &str, name: &str, group: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: id.to_string(),
            friendly_name: name.to_string(),
            group_name: group.to_string(),
            host_address: host.to_string(),
            ..ConnectionProfile::default()
        }
    }

    #[test]
    fn test_tui_app_search_favorites_navigation_and_no_vim_keys() {
        let dir = tempdir().expect("create temp config dir");
        let store = ProfileStore::in_config_dir(dir.path());
        store
            .upsert(make_profile("p1", "Alpha Box", "Lab", "192.0.2.10:4433"))
            .expect("upsert p1");
        store
            .upsert(make_profile("p2", "Bravo Node", "Prod", "192.0.2.20:4433"))
            .expect("upsert p2");
        store
            .upsert(make_profile(
                "p3",
                "Charlie Host",
                "Staging",
                "host.example.com:4433",
            ))
            .expect("upsert p3");

        let mut app = TuiApp::load(dir.path().to_path_buf()).expect("load TuiApp");
        assert_eq!(app.total_profile_count(), 3);
        assert_eq!(app.selected_index(), 0);
        assert_eq!(app.selected_profile().unwrap().friendly_name, "Alpha Box");

        // Down / Up / End / Home navigation.
        assert_eq!(app.handle_key(press(KeyCode::Down)), TuiAction::None);
        assert_eq!(app.selected_index(), 1);
        assert_eq!(app.handle_key(press(KeyCode::End)), TuiAction::None);
        assert_eq!(app.selected_index(), 2);
        assert_eq!(app.handle_key(press(KeyCode::Up)), TuiAction::None);
        assert_eq!(app.selected_index(), 1);
        assert_eq!(app.handle_key(press(KeyCode::Home)), TuiAction::None);
        assert_eq!(app.selected_index(), 0);

        // KeyEventKind::Release must be strictly ignored (Windows crossterm parity).
        assert_eq!(app.handle_key(release(KeyCode::Down)), TuiAction::None);
        assert_eq!(app.selected_index(), 0);
        assert_eq!(app.handle_key(release(KeyCode::Char(' '))), TuiAction::None);
        assert!(!app.is_favorite("p1"));
        assert_eq!(app.handle_key(release(KeyCode::Esc)), TuiAction::None);

        // Zero Vim bindings: h/j/k/l in ProfileList do not move selection or change focus.
        for vim_key in ['j', 'k', 'h', 'l'] {
            assert_eq!(
                app.handle_key(press(KeyCode::Char(vim_key))),
                TuiAction::None
            );
            assert_eq!(app.selected_index(), 0);
            assert_eq!(app.focus(), FocusArea::ProfileList);
        }

        // Move to Charlie Host (index 2) and favorite via Space -> persists & sorts first.
        app.handle_key(press(KeyCode::End));
        assert_eq!(app.selected_profile().unwrap().id, "p3");
        app.handle_key(press(KeyCode::Char(' ')));
        assert!(app.is_favorite("p3"));
        assert_eq!(app.visible_profiles()[0].id, "p3");
        assert_eq!(app.selected_index(), 0);
        // Verify persistence on disk.
        let persisted = store.load().expect("reload store");
        assert_eq!(persisted.favorite_ids, vec!["p3".to_string()]);

        // Toggle favorites_only with 's'.
        app.handle_key(press(KeyCode::Char('s')));
        assert!(app.favorites_only());
        assert_eq!(app.visible_profiles().len(), 1);
        assert_eq!(app.visible_profiles()[0].id, "p3");

        // Toggle favorite off with 'f', then turn off favorites_only.
        app.handle_key(press(KeyCode::Char('f')));
        assert!(!app.is_favorite("p3"));
        assert_eq!(app.visible_profiles().len(), 0);
        app.handle_key(press(KeyCode::Char('s')));
        assert!(!app.favorites_only());
        assert_eq!(app.visible_profiles().len(), 3);

        // Focus search with '/', filter by group ("prod"), then name ("alpha"), then host ("example.com").
        app.handle_key(press(KeyCode::Char('/')));
        assert_eq!(app.focus(), FocusArea::Search);
        for ch in "prod".chars() {
            app.handle_key(press(KeyCode::Char(ch)));
        }
        assert_eq!(app.visible_profiles().len(), 1);
        assert_eq!(app.visible_profiles()[0].id, "p2");

        // Esc in Search clears query and returns to ProfileList; re-enter search to filter by name.
        app.handle_key(press(KeyCode::Esc));
        assert_eq!(app.focus(), FocusArea::ProfileList);
        assert!(app.search_query().is_empty());

        app.handle_key(press(KeyCode::Char('/')));
        for ch in "alpha".chars() {
            app.handle_key(press(KeyCode::Char(ch)));
        }
        assert_eq!(app.visible_profiles().len(), 1);
        assert_eq!(app.visible_profiles()[0].id, "p1");

        // Backspace clears and filter by host ("example.com").
        for _ in 0..5 {
            app.handle_key(press(KeyCode::Backspace));
        }
        for ch in "example.com".chars() {
            app.handle_key(press(KeyCode::Char(ch)));
        }
        assert_eq!(app.search_query(), "example.com");
        assert_eq!(app.visible_profiles().len(), 1);
        assert_eq!(app.visible_profiles()[0].id, "p3");

        // Return to list keeping search query, then Enter connects to filtered profile.
        app.handle_key(press(KeyCode::Enter));
        assert_eq!(app.focus(), FocusArea::ProfileList);
        let action = app.handle_key(press(KeyCode::Enter));
        match action {
            TuiAction::Connect(profile) => assert_eq!(profile.id, "p3"),
            other => panic!("expected TuiAction::Connect(p3), got {other:?}"),
        }

        // First Esc in ProfileList clears non-empty search query; second Esc emits Quit.
        assert_eq!(app.handle_key(press(KeyCode::Esc)), TuiAction::None);
        assert!(app.search_query().is_empty());
        assert_eq!(app.visible_profiles().len(), 3);
        assert_eq!(app.handle_key(press(KeyCode::Esc)), TuiAction::Quit);
    }

    #[test]
    fn test_tui_app_apply_session_outcome_sets_status_banner() {
        let dir = tempdir().expect("create temp config dir");
        let mut app = TuiApp::load(dir.path().to_path_buf()).expect("load TuiApp");

        app.apply_session_outcome("Alpha Box", SessionOutcome::DisconnectedByUser);
        assert_eq!(app.status().kind, StatusKind::Info);
        assert!(app.status().message.contains("Alpha Box"));

        app.apply_session_outcome(
            "Bravo Node",
            SessionOutcome::HostDisconnected {
                reason: String::from("host shutting down"),
            },
        );
        assert_eq!(app.status().kind, StatusKind::Warn);
        assert!(app.status().message.contains("Bravo Node"));
        assert!(app.status().message.contains("host shutting down"));

        app.apply_session_outcome(
            "Charlie Host",
            SessionOutcome::Failed {
                error: String::from("host key not pinned"),
            },
        );
        assert_eq!(app.status().kind, StatusKind::Error);
        assert!(app.status().message.contains("Charlie Host"));
        assert!(app.status().message.contains("host key not pinned"));
    }
}
