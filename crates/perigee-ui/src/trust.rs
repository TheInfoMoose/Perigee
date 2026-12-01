//! File-backed Node Identity & Trust UI state (`TrustUiState`).
//!
//! Manages loading/creating the local Ed25519 node identity public key (`identity.key`)
//! and inspecting, pinning/adding, and removing entries in `known_hosts` and
//! `trusted_clients` inside the configured Perigee config directory.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use perigee_net::{
    IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NodeIdentity, TRUSTED_CLIENTS_FILE_NAME,
    TrustedKeys, node_key_from_hex, node_key_to_hex,
};

/// Selects which trust list is currently active in the Trust settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrustListKind {
    #[default]
    KnownHosts,
    TrustedClients,
}

impl TrustListKind {
    /// Human-readable display label for this trust list.
    pub fn label(&self) -> &'static str {
        match self {
            Self::KnownHosts => "Known Hosts",
            Self::TrustedClients => "Trusted Clients",
        }
    }

    /// File name for this trust list inside the Perigee config directory.
    pub fn file_name(&self) -> &'static str {
        match self {
            Self::KnownHosts => KNOWN_HOSTS_FILE_NAME,
            Self::TrustedClients => TRUSTED_CLIENTS_FILE_NAME,
        }
    }
}

/// Read-only view model for a single entry in `known_hosts` or `trusted_clients`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustEntryView {
    pub label: String,
    pub key_hex: String,
}

/// File-backed UI state for inspecting the local node identity and editing trust lists.
#[derive(Debug, Clone, Default)]
pub struct TrustUiState {
    pub config_dir: Option<PathBuf>,
    pub node_key_hex: Option<String>,
    pub known_hosts: Vec<TrustEntryView>,
    pub trusted_clients: Vec<TrustEntryView>,
    pub active_list: TrustListKind,
    pub label_input: String,
    pub key_input: String,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
}

impl TrustUiState {
    /// Returns the entries for the currently selected [`TrustListKind`].
    pub fn active_entries(&self) -> &[TrustEntryView] {
        match self.active_list {
            TrustListKind::KnownHosts => &self.known_hosts,
            TrustListKind::TrustedClients => &self.trusted_clients,
        }
    }

    /// Loads or creates `identity.key` and reloads `known_hosts` and `trusted_clients` from `dir`.
    ///
    /// Clears `error_message` on success; records any I/O or parse failure into `error_message`
    /// without panicking.
    pub fn reload(&mut self, dir: &Path) {
        self.config_dir = Some(dir.to_path_buf());
        match load_trust_snapshot(dir) {
            Ok((node_key_hex, known_hosts, trusted_clients)) => {
                self.node_key_hex = Some(node_key_hex);
                self.known_hosts = known_hosts;
                self.trusted_clients = trusted_clients;
                self.error_message = None;
            }
            Err(err) => {
                self.error_message = Some(format!("{err:#}"));
            }
        }
    }

    /// Validates `label_input` and `key_input`, persists the entry to the active trust list
    /// in `dir`, clears the inputs on success, and reloads both trust lists.
    pub fn add_entry(&mut self, dir: &Path) -> Result<()> {
        let label = self.label_input.trim().to_string();
        let key_text = self.key_input.trim().to_string();

        if label.is_empty() || label.chars().any(char::is_whitespace) {
            let msg = String::from(
                "Trust label must be non-empty and contain no whitespace or newlines.",
            );
            self.error_message = Some(msg.clone());
            self.status_message = None;
            return Err(anyhow!(msg));
        }

        let key = match node_key_from_hex(&key_text) {
            Ok(key) => key,
            Err(err) => {
                self.error_message = Some(format!("Invalid node key: {err:#}"));
                self.status_message = None;
                return Err(err);
            }
        };

        let path = dir.join(self.active_list.file_name());
        let store = match TrustedKeys::load(&path) {
            Ok(store) => store,
            Err(err) => {
                self.error_message = Some(format!("{err:#}"));
                self.status_message = None;
                return Err(err);
            }
        };

        let write_result = match self.active_list {
            TrustListKind::KnownHosts => store.pin(key, &label),
            TrustListKind::TrustedClients => store.add(key, &label),
        };

        if let Err(err) = write_result {
            self.error_message = Some(format!("{err:#}"));
            self.status_message = None;
            return Err(err);
        }

        self.label_input.clear();
        self.key_input.clear();
        self.error_message = None;
        self.status_message = Some(format!(
            "Saved '{}' to {}.",
            label,
            self.active_list.label()
        ));
        self.reload(dir);
        Ok(())
    }

    /// Removes an entry from `list` in `dir`, updates status/error messages, and reloads
    /// from `dir`.
    ///
    /// For [`TrustListKind::KnownHosts`], removal matches by `label` via
    /// [`TrustedKeys::remove_label`] so sibling labels pinned to the same host key are preserved.
    /// For [`TrustListKind::TrustedClients`], removal matches by `key_hex` via
    /// [`TrustedKeys::remove`].
    pub fn remove_entry(
        &mut self,
        dir: &Path,
        list: TrustListKind,
        label: &str,
        key_hex: &str,
    ) -> Result<bool> {
        let removed = match list {
            TrustListKind::KnownHosts => {
                let trimmed_label = label.trim();
                if trimmed_label.is_empty() {
                    let msg = String::from("Trust label must be non-empty.");
                    self.error_message = Some(msg.clone());
                    self.status_message = None;
                    return Err(anyhow!(msg));
                }

                let path = dir.join(list.file_name());
                let store = match TrustedKeys::load(&path) {
                    Ok(store) => store,
                    Err(err) => {
                        self.error_message = Some(format!("{err:#}"));
                        self.status_message = None;
                        return Err(err);
                    }
                };

                match store.remove_label(trimmed_label) {
                    Ok(removed) => removed,
                    Err(err) => {
                        self.error_message = Some(format!("{err:#}"));
                        self.status_message = None;
                        return Err(err);
                    }
                }
            }
            TrustListKind::TrustedClients => {
                let key = match node_key_from_hex(key_hex) {
                    Ok(key) => key,
                    Err(err) => {
                        self.error_message = Some(format!("Invalid node key: {err:#}"));
                        self.status_message = None;
                        return Err(err);
                    }
                };

                let path = dir.join(list.file_name());
                let store = match TrustedKeys::load(&path) {
                    Ok(store) => store,
                    Err(err) => {
                        self.error_message = Some(format!("{err:#}"));
                        self.status_message = None;
                        return Err(err);
                    }
                };

                match store.remove(&key) {
                    Ok(removed) => removed,
                    Err(err) => {
                        self.error_message = Some(format!("{err:#}"));
                        self.status_message = None;
                        return Err(err);
                    }
                }
            }
        };

        self.error_message = None;
        self.status_message = Some(if removed {
            format!("Removed entry from {}.", list.label())
        } else {
            format!("Entry not found in {}.", list.label())
        });
        self.reload(dir);
        Ok(removed)
    }
}

fn load_trust_snapshot(dir: &Path) -> Result<(String, Vec<TrustEntryView>, Vec<TrustEntryView>)> {
    let identity = NodeIdentity::load_or_create(&dir.join(IDENTITY_FILE_NAME))?;
    let node_key_hex = node_key_to_hex(&identity.public_key());
    let known_hosts = load_entries(&dir.join(KNOWN_HOSTS_FILE_NAME))?;
    let trusted_clients = load_entries(&dir.join(TRUSTED_CLIENTS_FILE_NAME))?;
    Ok((node_key_hex, known_hosts, trusted_clients))
}

fn load_entries(path: &Path) -> Result<Vec<TrustEntryView>> {
    let store = TrustedKeys::load(path)?;
    Ok(store
        .entries()
        .into_iter()
        .map(|entry| TrustEntryView {
            label: entry.label,
            key_hex: node_key_to_hex(&entry.key),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_trust_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("perigee-ui-trust-{name}-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp trust dir");
        dir
    }

    #[test]
    fn test_trust_ui_state_reload_creates_identity_and_loads_empty_lists() {
        let dir = temp_trust_dir("reload-empty");
        let mut state = TrustUiState::default();

        state.reload(&dir);

        assert!(dir.join(IDENTITY_FILE_NAME).exists());
        assert_eq!(state.config_dir.as_deref(), Some(dir.as_path()));
        let key_hex = state
            .node_key_hex
            .as_deref()
            .expect("node_key_hex should be populated");
        assert_eq!(key_hex.len(), 64);
        assert!(key_hex.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(state.known_hosts.is_empty());
        assert!(state.trusted_clients.is_empty());
        assert!(state.active_entries().is_empty());
        assert!(state.error_message.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_trust_ui_state_add_and_remove_known_host_persists() {
        let dir = temp_trust_dir("known-host-persist");
        let key_hex = "ab".repeat(32);
        let mut state = TrustUiState::default();
        state.reload(&dir);

        state.active_list = TrustListKind::KnownHosts;
        state.label_input = String::from("192.0.2.10:4433");
        state.key_input = key_hex.clone();

        state.add_entry(&dir).expect("add_entry should succeed");
        assert!(state.label_input.is_empty());
        assert!(state.key_input.is_empty());
        assert!(state.error_message.is_none());
        assert!(state.status_message.is_some());
        assert!(dir.join(KNOWN_HOSTS_FILE_NAME).exists());
        assert_eq!(
            state.known_hosts,
            vec![TrustEntryView {
                label: String::from("192.0.2.10:4433"),
                key_hex: key_hex.clone(),
            }]
        );

        let mut fresh = TrustUiState::default();
        fresh.reload(&dir);
        assert_eq!(fresh.known_hosts, state.known_hosts);
        assert!(fresh.error_message.is_none());

        let removed = fresh
            .remove_entry(&dir, TrustListKind::KnownHosts, "192.0.2.10:4433", &key_hex)
            .expect("remove_entry should succeed");
        assert!(removed);
        assert!(fresh.known_hosts.is_empty());
        assert!(fresh.error_message.is_none());

        let on_disk = TrustedKeys::load(dir.join(KNOWN_HOSTS_FILE_NAME))
            .expect("known_hosts should reload cleanly");
        assert!(on_disk.entries().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_trust_ui_state_add_trusted_client_and_validation_errors() {
        let dir = temp_trust_dir("trusted-client-validation");
        let mut state = TrustUiState::default();
        state.reload(&dir);
        state.active_list = TrustListKind::TrustedClients;

        // Invalid hex key: returns Err, sets error_message, preserves inputs, writes nothing.
        state.label_input = String::from("testuser-laptop");
        state.key_input = String::from("not-a-valid-hex-key");
        assert!(state.add_entry(&dir).is_err());
        assert!(state.error_message.is_some());
        assert_eq!(state.label_input, "testuser-laptop");
        assert_eq!(state.key_input, "not-a-valid-hex-key");
        assert!(!dir.join(TRUSTED_CLIENTS_FILE_NAME).exists());

        // Empty label: returns Err, sets error_message, preserves inputs, writes nothing.
        let valid_key = "cd".repeat(32);
        state.label_input = String::from("   ");
        state.key_input = valid_key.clone();
        assert!(state.add_entry(&dir).is_err());
        assert!(state.error_message.is_some());
        assert_eq!(state.label_input, "   ");
        assert_eq!(state.key_input, valid_key);
        assert!(!dir.join(TRUSTED_CLIENTS_FILE_NAME).exists());

        // Label with whitespace: returns Err, sets error_message, preserves inputs, writes nothing.
        state.label_input = String::from("testuser laptop");
        state.key_input = valid_key.clone();
        assert!(state.add_entry(&dir).is_err());
        assert!(state.error_message.is_some());
        assert_eq!(state.label_input, "testuser laptop");
        assert_eq!(state.key_input, valid_key);
        assert!(!dir.join(TRUSTED_CLIENTS_FILE_NAME).exists());

        // Valid trusted client entry persists to trusted_clients.
        state.label_input = String::from("testuser-laptop");
        state.key_input = valid_key.clone();
        state
            .add_entry(&dir)
            .expect("valid trusted client should persist");
        assert!(state.label_input.is_empty());
        assert!(state.key_input.is_empty());
        assert!(state.error_message.is_none());
        assert!(dir.join(TRUSTED_CLIENTS_FILE_NAME).exists());
        assert_eq!(
            state.active_entries(),
            &[TrustEntryView {
                label: String::from("testuser-laptop"),
                key_hex: valid_key.clone(),
            }]
        );

        let on_disk = TrustedKeys::load(dir.join(TRUSTED_CLIENTS_FILE_NAME))
            .expect("trusted_clients should reload cleanly");
        assert_eq!(on_disk.entries().len(), 1);
        assert_eq!(on_disk.entries()[0].label, "testuser-laptop");
        assert_eq!(node_key_to_hex(&on_disk.entries()[0].key), valid_key);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_trust_ui_state_remove_known_host_preserves_sibling_label_with_same_key() {
        let dir = temp_trust_dir("known-host-sibling-label");
        let key_hex = "ab".repeat(32);
        let mut state = TrustUiState::default();
        state.reload(&dir);
        state.active_list = TrustListKind::KnownHosts;

        state.label_input = String::from("192.0.2.10:4433");
        state.key_input = key_hex.clone();
        state.add_entry(&dir).expect("first pin should succeed");

        state.label_input = String::from("192.0.2.11:4433");
        state.key_input = key_hex.clone();
        state.add_entry(&dir).expect("second pin should succeed");

        assert_eq!(state.known_hosts.len(), 2);

        let removed = state
            .remove_entry(&dir, TrustListKind::KnownHosts, "192.0.2.10:4433", &key_hex)
            .expect("remove_entry should succeed");
        assert!(removed);
        assert!(state.error_message.is_none());
        assert_eq!(
            state.known_hosts,
            vec![TrustEntryView {
                label: String::from("192.0.2.11:4433"),
                key_hex: key_hex.clone(),
            }]
        );

        let on_disk = TrustedKeys::load(dir.join(KNOWN_HOSTS_FILE_NAME))
            .expect("known_hosts should reload cleanly");
        assert_eq!(on_disk.entries().len(), 1);
        assert_eq!(on_disk.entries()[0].label, "192.0.2.11:4433");
        assert_eq!(node_key_to_hex(&on_disk.entries()[0].key), key_hex);

        let _ = fs::remove_dir_all(&dir);
    }
}
