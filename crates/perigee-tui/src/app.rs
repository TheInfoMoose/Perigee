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
    IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NODE_KEY_LEN, NodeIdentity, TrustedKey, TrustedKeys,
};

use crate::forms::{
    ModalState, PairFormEvent, PairFormState, PairSubmission, ProfileFormEvent, ProfileFormState,
    TrustManagerEvent, TrustManagerFocus, TrustManagerState,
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
    PairHost(PairSubmission),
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
    modal: ModalState,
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
            modal: ModalState::None,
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

        if !matches!(self.modal, ModalState::None) {
            return self.handle_modal_key(key);
        }

        match self.focus {
            FocusArea::ProfileList => self.handle_profile_list_key(key),
            FocusArea::Search => self.handle_search_key(key),
        }
    }

    /// Applies the result of an asynchronous SSH host-pairing operation.
    ///
    /// On `Ok(())`, pins `host_key` for the canonical target in `known_hosts`, reloads
    /// `known_hosts`, closes the pairing modal, and sets a [`StatusKind::Ok`] banner.
    /// On `Err(err)`, surfaces an error status without logging any pairing secret.
    pub fn apply_pair_result(
        &mut self,
        target: &str,
        host_key: [u8; NODE_KEY_LEN],
        result: Result<()>,
    ) {
        match result {
            Ok(()) => {
                let canonical = match canonical_target(target) {
                    Ok(label) => label,
                    Err(err) => {
                        self.status = StatusBanner {
                            kind: StatusKind::Error,
                            message: format!(
                                "Pairing succeeded, but target '{target}' is invalid: {err}"
                            ),
                        };
                        return;
                    }
                };
                if let Err(err) = self.known_hosts.pin(host_key, &canonical) {
                    self.status = StatusBanner {
                        kind: StatusKind::Error,
                        message: format!(
                            "Pairing succeeded, but pinning host key for {canonical} failed: {err}"
                        ),
                    };
                    return;
                }
                match TrustedKeys::load(self.config_dir.join(KNOWN_HOSTS_FILE_NAME)) {
                    Ok(reloaded) => {
                        self.known_hosts = reloaded;
                    }
                    Err(err) => {
                        self.status = StatusBanner {
                            kind: StatusKind::Error,
                            message: format!(
                                "Paired and pinned {canonical}, but reloading known_hosts failed: {err}"
                            ),
                        };
                        return;
                    }
                }
                if matches!(self.modal, ModalState::PairForm(_)) {
                    self.modal = ModalState::None;
                }
                self.status = StatusBanner {
                    kind: StatusKind::Ok,
                    message: format!("Paired and pinned host key for {canonical}."),
                };
            }
            Err(err) => {
                if let ModalState::PairForm(ref mut form) = self.modal {
                    form.error = Some(format!("Pairing failed: {err}"));
                }
                self.status = StatusBanner {
                    kind: StatusKind::Error,
                    message: format!("Pairing with {target} failed: {err}"),
                };
            }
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

    /// Returns the currently active modal dialog state.
    pub fn modal(&self) -> &ModalState {
        &self.modal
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
            KeyCode::Char('n' | 'N') if !has_alt => {
                self.modal = ModalState::ProfileForm(ProfileFormState::new_create());
                TuiAction::None
            }
            KeyCode::Char('e' | 'E') if no_ctrl_alt => {
                if let Some(profile) = self.selected_profile().cloned() {
                    self.modal = ModalState::ProfileForm(ProfileFormState::new_edit(&profile));
                } else {
                    self.status = StatusBanner {
                        kind: StatusKind::Warn,
                        message: String::from("No connection selected to edit."),
                    };
                }
                TuiAction::None
            }
            KeyCode::Char('d' | 'D') if no_ctrl_alt => {
                self.open_delete_confirm();
                TuiAction::None
            }
            KeyCode::Delete => {
                self.open_delete_confirm();
                TuiAction::None
            }
            KeyCode::Char('p' | 'P') if no_ctrl_alt => {
                let selected = self.selected_profile().cloned();
                self.modal = ModalState::PairForm(PairFormState::for_profile(selected.as_ref()));
                TuiAction::None
            }
            KeyCode::Char('t' | 'T') if no_ctrl_alt => {
                let entries = self.known_hosts.entries();
                self.modal = ModalState::TrustManager(TrustManagerState::from_entries(entries));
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

    fn open_delete_confirm(&mut self) {
        if let Some(profile) = self.selected_profile().cloned() {
            self.modal = ModalState::ConfirmDelete {
                profile_id: profile.id,
                friendly_name: profile.friendly_name,
                host_address: profile.host_address,
            };
        } else {
            self.status = StatusBanner {
                kind: StatusKind::Warn,
                message: String::from("No connection selected to delete."),
            };
        }
    }

    fn confirm_delete_profile(&mut self, profile_id: &str, friendly_name: &str) {
        self.modal = ModalState::None;
        match self.profile_store.remove(profile_id) {
            Ok(_) => {
                if let Err(err) = self.reload() {
                    self.status = StatusBanner {
                        kind: StatusKind::Error,
                        message: format!(
                            "Deleted connection '{friendly_name}', but reload failed: {err}"
                        ),
                    };
                    return;
                }
                self.status = StatusBanner {
                    kind: StatusKind::Ok,
                    message: format!("Deleted connection '{friendly_name}'."),
                };
            }
            Err(err) => {
                self.status = StatusBanner {
                    kind: StatusKind::Error,
                    message: format!("Failed to delete connection '{friendly_name}': {err}"),
                };
            }
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> TuiAction {
        match &mut self.modal {
            ModalState::None => TuiAction::None,
            ModalState::ProfileForm(form) => {
                let event = form.handle_key(key);
                match event {
                    ProfileFormEvent::None => TuiAction::None,
                    ProfileFormEvent::Cancel => {
                        self.modal = ModalState::None;
                        TuiAction::None
                    }
                    ProfileFormEvent::Submit(profile) => {
                        let is_edit = form.is_edit;
                        match self.profile_store.upsert(profile) {
                            Ok(saved) => {
                                self.modal = ModalState::None;
                                if let Err(err) = self.reload() {
                                    self.status = StatusBanner {
                                        kind: StatusKind::Error,
                                        message: format!(
                                            "Saved connection '{}', but reload failed: {err}",
                                            saved.friendly_name
                                        ),
                                    };
                                    return TuiAction::None;
                                }
                                if let Some(new_idx) = self
                                    .visible_profiles()
                                    .iter()
                                    .position(|candidate| candidate.id == saved.id)
                                {
                                    self.selected_index = new_idx;
                                }
                                self.status = StatusBanner {
                                    kind: StatusKind::Ok,
                                    message: if is_edit {
                                        format!("Updated connection '{}'.", saved.friendly_name)
                                    } else {
                                        format!("Added connection '{}'.", saved.friendly_name)
                                    },
                                };
                            }
                            Err(err) => {
                                form.error = Some(err.to_string());
                            }
                        }
                        TuiAction::None
                    }
                }
            }
            ModalState::ConfirmDelete {
                profile_id,
                friendly_name,
                ..
            } => {
                let no_ctrl_alt = !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
                match key.code {
                    KeyCode::Esc => {
                        self.modal = ModalState::None;
                        TuiAction::None
                    }
                    KeyCode::Char('n' | 'N') if no_ctrl_alt => {
                        self.modal = ModalState::None;
                        TuiAction::None
                    }
                    KeyCode::Enter => {
                        let id = profile_id.clone();
                        let name = friendly_name.clone();
                        self.confirm_delete_profile(&id, &name);
                        TuiAction::None
                    }
                    KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                        let id = profile_id.clone();
                        let name = friendly_name.clone();
                        self.confirm_delete_profile(&id, &name);
                        TuiAction::None
                    }
                    _ => TuiAction::None,
                }
            }
            ModalState::PairForm(form) => match form.handle_key(key) {
                PairFormEvent::None => TuiAction::None,
                PairFormEvent::Cancel => {
                    self.modal = ModalState::None;
                    TuiAction::None
                }
                PairFormEvent::Submit(submission) => TuiAction::PairHost(submission),
            },
            ModalState::TrustManager(state) => {
                let event = state.handle_key(key);
                match event {
                    TrustManagerEvent::None => TuiAction::None,
                    TrustManagerEvent::Close => {
                        self.modal = ModalState::None;
                        TuiAction::None
                    }
                    TrustManagerEvent::AddPin {
                        canonical_label,
                        host_key,
                    } => {
                        match self.known_hosts.pin(host_key, &canonical_label) {
                            Ok(()) => {
                                match TrustedKeys::load(self.config_dir.join(KNOWN_HOSTS_FILE_NAME))
                                {
                                    Ok(reloaded) => {
                                        let entries = reloaded.entries();
                                        self.known_hosts = reloaded;
                                        state.refresh_entries(entries);
                                        state.pin_target.clear();
                                        state.pin_host_key_hex.clear();
                                        state.error = None;
                                        state.focus = TrustManagerFocus::List;
                                        self.status = StatusBanner {
                                            kind: StatusKind::Ok,
                                            message: format!(
                                                "Pinned host key for {canonical_label}."
                                            ),
                                        };
                                    }
                                    Err(err) => {
                                        state.error = Some(format!(
                                            "Pinned host key, but reload failed: {err}"
                                        ));
                                    }
                                }
                            }
                            Err(err) => {
                                state.error = Some(format!("Failed to pin host key: {err}"));
                            }
                        }
                        TuiAction::None
                    }
                    TrustManagerEvent::RemoveSelected { label } => {
                        match self.known_hosts.remove_label(&label) {
                            Ok(true) => {
                                match TrustedKeys::load(self.config_dir.join(KNOWN_HOSTS_FILE_NAME))
                                {
                                    Ok(reloaded) => {
                                        let entries = reloaded.entries();
                                        self.known_hosts = reloaded;
                                        state.refresh_entries(entries);
                                        state.error = None;
                                        self.status = StatusBanner {
                                            kind: StatusKind::Ok,
                                            message: format!(
                                                "Removed pinned host key for {label}."
                                            ),
                                        };
                                    }
                                    Err(err) => {
                                        state.error = Some(format!(
                                            "Removed host key, but reload failed: {err}"
                                        ));
                                    }
                                }
                            }
                            Ok(false) => {
                                state.error =
                                    Some(format!("Pinned host key for '{label}' was not found."));
                            }
                            Err(err) => {
                                state.error =
                                    Some(format!("Failed to remove pinned host key: {err}"));
                            }
                        }
                        TuiAction::None
                    }
                }
            }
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

    fn type_text(app: &mut TuiApp, text: &str) {
        for ch in text.chars() {
            assert_eq!(app.handle_key(press(KeyCode::Char(ch))), TuiAction::None);
        }
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    #[test]
    fn test_profile_form_create_edit_delete_and_validation() {
        let dir = tempdir().expect("create temp config dir");
        let store = ProfileStore::in_config_dir(dir.path());
        let mut app = TuiApp::load(dir.path().to_path_buf()).expect("load TuiApp");

        // Open create form via 'n'.
        assert_eq!(app.handle_key(press(KeyCode::Char('n'))), TuiAction::None);
        assert!(matches!(app.modal(), ModalState::ProfileForm(f) if !f.is_edit));

        // Submit with empty name -> stays open with inline validation error.
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        match app.modal() {
            ModalState::ProfileForm(form) => {
                assert!(form.error.is_some(), "expected inline validation error");
            }
            other => panic!("expected ProfileForm to stay open, got {other:?}"),
        }

        // Fill FriendlyName, HostAddress, GroupName, VpnBinding, and toggle AutoReconnect.
        type_text(&mut app, "Office Workstation");
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, "192.0.2.10:4433");
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, "Work");
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, "wg0");
        app.handle_key(press(KeyCode::Tab));
        // AutoReconnect defaults to true; Space toggles it to false.
        app.handle_key(press(KeyCode::Char(' ')));

        // Submit -> modal closes and profile persists in ProfileStore.
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        assert_eq!(app.modal(), &ModalState::None);
        assert_eq!(app.status().kind, StatusKind::Ok);

        let saved = store.list().expect("list persisted profiles");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].friendly_name, "Office Workstation");
        assert_eq!(saved[0].host_address, "192.0.2.10:4433");
        assert_eq!(saved[0].group_name, "Work");
        assert_eq!(saved[0].vpn_binding.as_deref(), Some("wg0"));
        assert!(!saved[0].auto_reconnect);
        let original_id = saved[0].id.clone();

        // Open edit ('e') and rename -> persists in-place without duplicate.
        assert_eq!(app.handle_key(press(KeyCode::Char('e'))), TuiAction::None);
        assert!(matches!(app.modal(), ModalState::ProfileForm(f) if f.is_edit));
        app.handle_key(ctrl('u'));
        type_text(&mut app, "Office Primary");
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        assert_eq!(app.modal(), &ModalState::None);

        let after_edit = store.list().expect("list after edit");
        assert_eq!(after_edit.len(), 1);
        assert_eq!(after_edit[0].id, original_id);
        assert_eq!(after_edit[0].friendly_name, "Office Primary");

        // Attempt creating a second profile with duplicate friendly name -> rejected inline
        // without losing entered form state.
        assert_eq!(app.handle_key(press(KeyCode::Char('n'))), TuiAction::None);
        type_text(&mut app, "office primary");
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, "192.0.2.20:4433");
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        match app.modal() {
            ModalState::ProfileForm(form) => {
                assert!(
                    form.error
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains("duplicate"),
                    "expected duplicate error, got {:?}",
                    form.error
                );
                assert_eq!(form.friendly_name, "office primary");
                assert_eq!(form.host_address, "192.0.2.20:4433");
            }
            other => panic!("expected ProfileForm to stay open on duplicate, got {other:?}"),
        }

        // Cancel duplicate modal via Esc.
        assert_eq!(app.handle_key(press(KeyCode::Esc)), TuiAction::None);
        assert_eq!(app.modal(), &ModalState::None);

        // Delete ('d' -> 'Enter') -> removed from ProfileStore and selection clamped.
        assert_eq!(app.handle_key(press(KeyCode::Char('d'))), TuiAction::None);
        assert!(matches!(app.modal(), ModalState::ConfirmDelete { .. }));
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        assert_eq!(app.modal(), &ModalState::None);
        assert_eq!(app.total_profile_count(), 0);
        assert_eq!(app.selected_index(), 0);
        assert!(store.list().expect("list after delete").is_empty());
    }

    #[test]
    fn test_pair_form_validation_secret_redaction_and_apply_pair_result() {
        let dir = tempdir().expect("create temp config dir");
        let store = ProfileStore::in_config_dir(dir.path());
        store
            .upsert(make_profile("p1", "Lab Host", "Lab", "192.0.2.42:4433"))
            .expect("upsert profile");

        let mut app = TuiApp::load(dir.path().to_path_buf()).expect("load TuiApp");

        // Open pair form ('p') -> pre-filled from selected profile.
        assert_eq!(app.handle_key(press(KeyCode::Char('p'))), TuiAction::None);
        match app.modal() {
            ModalState::PairForm(form) => {
                assert_eq!(form.target, "192.0.2.42:4433");
                assert_eq!(form.pairing_port, "4434");
                assert_eq!(form.label, "perigee-tui");
            }
            other => panic!("expected PairForm, got {other:?}"),
        }

        // Navigate to HostKeyHex and enter an invalid hex key -> submit shows inline error.
        app.handle_key(press(KeyCode::Tab)); // PairingPort
        app.handle_key(press(KeyCode::Tab)); // HostKeyHex
        type_text(&mut app, "not-valid-hex");
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);
        match app.modal() {
            ModalState::PairForm(form) => {
                assert!(form.error.is_some(), "expected invalid host key error");
            }
            other => panic!("expected PairForm to stay open, got {other:?}"),
        }

        // Fix HostKeyHex to valid 64-char hex, fill Secret and Label.
        let expected_key = [0xABu8; NODE_KEY_LEN];
        let valid_hex = perigee_net::node_key_to_hex(&expected_key);
        app.handle_key(ctrl('u'));
        type_text(&mut app, &valid_hex);

        app.handle_key(press(KeyCode::Tab)); // Secret
        let raw_secret = "test-one-time-secret";
        type_text(&mut app, raw_secret);

        // Verify masked() renders '*' characters only and Debug never reveals the secret.
        match app.modal() {
            ModalState::PairForm(form) => {
                let masked = form.secret_masked();
                assert_eq!(masked.len(), raw_secret.len());
                assert!(masked.chars().all(|c| c == '*'));
                assert!(!format!("{form:?}").contains(raw_secret));
            }
            other => panic!("expected PairForm, got {other:?}"),
        }

        app.handle_key(press(KeyCode::Tab)); // Label
        app.handle_key(ctrl('u'));
        type_text(&mut app, "laptop");

        // Submit -> emits TuiAction::PairHost(submission).
        let submission = match app.handle_key(press(KeyCode::Enter)) {
            TuiAction::PairHost(sub) => sub,
            other => panic!("expected TuiAction::PairHost, got {other:?}"),
        };
        assert_eq!(submission.target, "192.0.2.42:4433");
        assert_eq!(submission.pairing_port, 4434);
        assert_eq!(submission.host_key, expected_key);
        assert_eq!(submission.label, "laptop");
        assert_eq!(submission.secret.as_str(), raw_secret);
        assert_eq!(submission.secret.masked(), "*".repeat(raw_secret.len()));
        assert!(!format!("{submission:?}").contains(raw_secret));

        // Applying Ok(()) pins key in known_hosts, closes modal, and sets StatusKind::Ok.
        app.apply_pair_result(&submission.target, submission.host_key, Ok(()));
        assert_eq!(app.modal(), &ModalState::None);
        assert_eq!(app.status().kind, StatusKind::Ok);
        let pinned = app
            .pinned_key_for_host("192.0.2.42:4433")
            .expect("host key should be pinned");
        assert_eq!(pinned.key, expected_key);
        assert_eq!(pinned.label, "192.0.2.42:4433");
    }

    #[test]
    fn test_trust_manager_pin_and_remove_known_host() {
        let dir = tempdir().expect("create temp config dir");
        let mut app = TuiApp::load(dir.path().to_path_buf()).expect("load TuiApp");

        // Open trust manager ('t').
        assert_eq!(app.handle_key(press(KeyCode::Char('t'))), TuiAction::None);
        assert!(matches!(app.modal(), ModalState::TrustManager(_)));
        assert!(app.known_hosts_entries().is_empty());

        // Tab to PinTarget, type "host.example.com", Tab to PinHostKeyHex, type valid 64-hex key.
        let key_bytes = [0x42u8; NODE_KEY_LEN];
        let key_hex = perigee_net::node_key_to_hex(&key_bytes);
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, "host.example.com");
        app.handle_key(press(KeyCode::Tab));
        type_text(&mut app, &key_hex);
        assert_eq!(app.handle_key(press(KeyCode::Enter)), TuiAction::None);

        // Persisted to known_hosts as "host.example.com:4433" and visible in known_hosts_entries().
        let entries = app.known_hosts_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "host.example.com:4433");
        assert_eq!(entries[0].key, key_bytes);
        assert_eq!(
            app.pinned_key_for_host("host.example.com")
                .expect("pinned key")
                .key,
            key_bytes
        );

        // Focus returned to List; press Delete to remove selected pin.
        assert_eq!(app.handle_key(press(KeyCode::Delete)), TuiAction::None);
        assert!(app.known_hosts_entries().is_empty());
        assert!(app.pinned_key_for_host("host.example.com").is_none());

        // Close trust manager via Esc.
        assert_eq!(app.handle_key(press(KeyCode::Esc)), TuiAction::None);
        assert_eq!(app.modal(), &ModalState::None);
    }
}
