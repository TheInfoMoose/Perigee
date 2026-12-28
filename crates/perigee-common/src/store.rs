//! Frontend-agnostic atomic persistence for [`ConnectionProfile`] catalogs (`profiles.json`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::ConnectionProfile;

/// Default filename for persisted connection profiles inside the Perigee config directory.
pub const PROFILES_FILE_NAME: &str = "profiles.json";

/// Current schema version for [`ProfileCatalog`].
pub const PROFILE_STORE_SCHEMA_VERSION: u32 = 1;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Typed error returned by [`ProfileStore`] operations.
#[derive(Debug, thiserror::Error)]
pub enum ProfileStoreError {
    #[error("profile store I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse profile store at {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("failed to parse imported profile JSON: {source}")]
    ImportParse {
        #[source]
        source: serde_json::Error,
    },
    #[error("failed to serialize profile catalog: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("unsupported profile store schema version: {0}")]
    UnsupportedSchemaVersion(u32),
    #[error("invalid connection profile: {0}")]
    InvalidProfile(String),
    #[error("duplicate connection profile: {0}")]
    DuplicateProfile(String),
    #[error("connection profile not found: {0}")]
    NotFound(String),
}

/// The Perigee config directory from the process environment (see
/// [`default_config_dir_with`]).
pub fn default_config_dir() -> Option<PathBuf> {
    default_config_dir_with(|key| std::env::var(key).ok())
}

/// The Perigee config directory: `PERIGEE_CONFIG_DIR`, else `%APPDATA%\Perigee` on Windows,
/// else `$XDG_CONFIG_HOME/perigee`, else `$HOME/.config/perigee`. Empty or whitespace-only
/// values are ignored.
pub fn default_config_dir_with(get: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let non_empty = |name: &str| get(name).filter(|value| !value.trim().is_empty());
    if let Some(dir) = non_empty("PERIGEE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        return non_empty("APPDATA").map(|dir| PathBuf::from(dir).join("Perigee"));
    }
    if let Some(dir) = non_empty("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(dir).join("perigee"));
    }
    non_empty("HOME").map(|dir| PathBuf::from(dir).join(".config").join("perigee"))
}

fn default_schema_version() -> u32 {
    PROFILE_STORE_SCHEMA_VERSION
}

/// Versioned on-disk catalog of connection profiles and favorite IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileCatalog {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<ConnectionProfile>,
    #[serde(default)]
    pub favorite_ids: Vec<String>,
}

impl Default for ProfileCatalog {
    fn default() -> Self {
        Self {
            version: PROFILE_STORE_SCHEMA_VERSION,
            profiles: Vec::new(),
            favorite_ids: Vec::new(),
        }
    }
}

/// Crash-safe, frontend-agnostic store for [`ConnectionProfile`] records backed by JSON on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileStore {
    path: PathBuf,
}

impl ProfileStore {
    /// Creates a store targeting `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Creates a store targeting `<dir>/profiles.json`.
    pub fn in_config_dir(dir: &Path) -> Self {
        Self::new(dir.join(PROFILES_FILE_NAME))
    }

    /// Returns the backing file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `true` if the backing file exists on disk.
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Loads the catalog from disk.
    ///
    /// Returns an empty [`ProfileCatalog`] without creating a file when the backing file does not
    /// exist. Rejects unsupported schema versions and malformed JSON without modifying the file.
    pub fn load(&self) -> Result<ProfileCatalog, ProfileStoreError> {
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(ProfileCatalog::default()),
            Err(source) => {
                return Err(ProfileStoreError::Io {
                    path: self.path.clone(),
                    source,
                });
            }
        };

        let mut catalog: ProfileCatalog =
            serde_json::from_str(&raw).map_err(|source| ProfileStoreError::Parse {
                path: self.path.clone(),
                source,
            })?;

        validate_schema_version(catalog.version)?;
        catalog.favorite_ids = normalize_favorite_ids(&catalog.profiles, &catalog.favorite_ids);
        Ok(catalog)
    }

    /// Validates and atomically persists `catalog` as pretty JSON with mode `0o600` on Unix.
    pub fn save(&self, catalog: &ProfileCatalog) -> Result<(), ProfileStoreError> {
        let mut seen_ids = HashSet::with_capacity(catalog.profiles.len());
        let mut seen_names = HashSet::with_capacity(catalog.profiles.len());
        let mut normalized_profiles = Vec::with_capacity(catalog.profiles.len());
        for profile in &catalog.profiles {
            let profile = normalize_profile(profile.clone())?;
            if !seen_ids.insert(profile.id.clone()) {
                return Err(ProfileStoreError::DuplicateProfile(format!(
                    "duplicate profile id '{}'",
                    profile.id
                )));
            }
            if !seen_names.insert(profile.friendly_name.to_lowercase()) {
                return Err(ProfileStoreError::DuplicateProfile(format!(
                    "duplicate profile friendly_name '{}'",
                    profile.friendly_name
                )));
            }
            normalized_profiles.push(profile);
        }

        let favorite_ids = normalize_favorite_ids(&normalized_profiles, &catalog.favorite_ids);
        let normalized = ProfileCatalog {
            version: PROFILE_STORE_SCHEMA_VERSION,
            profiles: normalized_profiles,
            favorite_ids,
        };

        let bytes = serde_json::to_vec_pretty(&normalized).map_err(ProfileStoreError::Serialize)?;
        write_atomic_private(&self.path, &bytes)
    }

    /// Lists all profiles currently stored in the catalog.
    pub fn list(&self) -> Result<Vec<ConnectionProfile>, ProfileStoreError> {
        Ok(self.load()?.profiles)
    }

    /// Finds a profile by exact trimmed `id` first, then case-insensitive trimmed `friendly_name`.
    pub fn find_by_id_or_name(
        &self,
        query: &str,
    ) -> Result<Option<ConnectionProfile>, ProfileStoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let catalog = self.load()?;
        Ok(find_profile_index(&catalog.profiles, trimmed)
            .map(|index| catalog.profiles[index].clone()))
    }

    /// Inserts a new profile or replaces an existing profile with the same `id` in place.
    ///
    /// Trims `id`, `friendly_name`, and `host_address`, and rejects invalid fields and
    /// case-insensitive `friendly_name` collisions belonging to a different `id`.
    pub fn upsert(
        &self,
        profile: ConnectionProfile,
    ) -> Result<ConnectionProfile, ProfileStoreError> {
        let profile = normalize_profile(profile)?;
        let mut catalog = self.load()?;

        let target_id = profile.id.as_str();
        let target_name_lower = profile.friendly_name.to_lowercase();

        if catalog.profiles.iter().any(|existing| {
            existing.id.trim() != target_id
                && existing.friendly_name.trim().to_lowercase() == target_name_lower
        }) {
            return Err(ProfileStoreError::DuplicateProfile(format!(
                "profile with friendly_name '{}' already exists",
                profile.friendly_name
            )));
        }

        if let Some(existing) = catalog
            .profiles
            .iter_mut()
            .find(|existing| existing.id.trim() == target_id)
        {
            *existing = profile.clone();
        } else {
            catalog.profiles.push(profile.clone());
        }

        self.save(&catalog)?;
        Ok(profile)
    }

    /// Removes a profile matching exact trimmed `id` or case-insensitive trimmed `friendly_name`,
    /// clears its favorite entry, and persists atomically.
    pub fn remove(&self, id_or_name: &str) -> Result<ConnectionProfile, ProfileStoreError> {
        let trimmed = id_or_name.trim();
        if trimmed.is_empty() {
            return Err(ProfileStoreError::NotFound(id_or_name.to_string()));
        }

        let mut catalog = self.load()?;
        let index = find_profile_index(&catalog.profiles, trimmed)
            .ok_or_else(|| ProfileStoreError::NotFound(trimmed.to_string()))?;
        let removed = catalog.profiles.remove(index);
        let removed_id = removed.id.trim();
        catalog.favorite_ids.retain(|fav| fav.trim() != removed_id);
        self.save(&catalog)?;
        Ok(removed)
    }

    /// Marks or unmarks an existing profile ID as a favorite and persists atomically.
    pub fn set_favorite(&self, id: &str, is_favorite: bool) -> Result<bool, ProfileStoreError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        let mut catalog = self.load()?;
        let canonical_id = catalog
            .profiles
            .iter()
            .find(|profile| profile.id.trim() == trimmed)
            .map(|profile| profile.id.trim().to_string())
            .ok_or_else(|| ProfileStoreError::NotFound(id.to_string()))?;

        if is_favorite {
            if !catalog
                .favorite_ids
                .iter()
                .any(|fav| fav.trim() == canonical_id)
            {
                catalog.favorite_ids.push(canonical_id);
            }
        } else {
            catalog
                .favorite_ids
                .retain(|fav| fav.trim() != canonical_id);
        }

        self.save(&catalog)?;
        Ok(is_favorite)
    }

    /// Serializes the current catalog as pretty JSON.
    pub fn export_json(&self) -> Result<String, ProfileStoreError> {
        let catalog = self.load()?;
        serde_json::to_string_pretty(&catalog).map_err(ProfileStoreError::Serialize)
    }

    /// Imports profiles from either a [`ProfileCatalog`] JSON object or a bare JSON array of
    /// [`ConnectionProfile`] values, disambiguating colliding IDs and names, preserving remapped
    /// `favorite_ids`, and persisting atomically.
    pub fn import_json(&self, json: &str) -> Result<Vec<ConnectionProfile>, ProfileStoreError> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|source| ProfileStoreError::ImportParse { source })?;

        let (incoming, imported_favorites): (Vec<ConnectionProfile>, Vec<String>) = match value {
            serde_json::Value::Array(_) => {
                let profiles = serde_json::from_value(value)
                    .map_err(|source| ProfileStoreError::ImportParse { source })?;
                (profiles, Vec::new())
            }
            serde_json::Value::Object(_) => {
                let imported_catalog: ProfileCatalog = serde_json::from_value(value)
                    .map_err(|source| ProfileStoreError::ImportParse { source })?;
                validate_schema_version(imported_catalog.version)?;
                (imported_catalog.profiles, imported_catalog.favorite_ids)
            }
            _ => match serde_json::from_str::<ProfileCatalog>(json) {
                Ok(imported_catalog) => {
                    validate_schema_version(imported_catalog.version)?;
                    (imported_catalog.profiles, imported_catalog.favorite_ids)
                }
                Err(source) => return Err(ProfileStoreError::ImportParse { source }),
            },
        };

        let incoming: Vec<ConnectionProfile> = incoming
            .into_iter()
            .map(normalize_profile)
            .collect::<Result<Vec<_>, _>>()?;

        let mut catalog = self.load()?;
        let mut existing_ids: HashSet<String> = catalog
            .profiles
            .iter()
            .map(|profile| profile.id.trim().to_string())
            .collect();
        let mut existing_names: HashSet<String> = catalog
            .profiles
            .iter()
            .map(|profile| profile.friendly_name.trim().to_lowercase())
            .collect();

        let mut id_remap: HashMap<String, String> = HashMap::with_capacity(incoming.len());
        let mut imported = Vec::with_capacity(incoming.len());
        for mut profile in incoming {
            let old_id = profile.id.clone();
            if existing_ids.contains(&profile.id) {
                let mut fresh_id = uuid::Uuid::new_v4().to_string();
                while existing_ids.contains(&fresh_id) {
                    fresh_id = uuid::Uuid::new_v4().to_string();
                }
                profile.id = fresh_id;
            }
            existing_ids.insert(profile.id.clone());
            id_remap.entry(old_id).or_insert_with(|| profile.id.clone());

            let base_name = profile.friendly_name.clone();
            if existing_names.contains(&base_name.to_lowercase()) {
                let mut candidate = format!("{base_name} (Imported)");
                let mut counter: u32 = 2;
                while existing_names.contains(&candidate.to_lowercase()) {
                    candidate = format!("{base_name} (Imported {counter})");
                    counter += 1;
                }
                profile.friendly_name = candidate;
            }
            existing_names.insert(profile.friendly_name.to_lowercase());

            catalog.profiles.push(profile.clone());
            imported.push(profile);
        }

        let mut existing_favorites: HashSet<String> = catalog
            .favorite_ids
            .iter()
            .map(|id| id.trim().to_string())
            .collect();
        for fav_id in imported_favorites {
            if let Some(mapped_id) = id_remap.get(fav_id.trim())
                && existing_favorites.insert(mapped_id.clone())
            {
                catalog.favorite_ids.push(mapped_id.clone());
            }
        }

        self.save(&catalog)?;
        Ok(imported)
    }
}

fn validate_schema_version(version: u32) -> Result<(), ProfileStoreError> {
    if version == 0 || version > PROFILE_STORE_SCHEMA_VERSION {
        return Err(ProfileStoreError::UnsupportedSchemaVersion(version));
    }
    Ok(())
}

fn normalize_profile(
    mut profile: ConnectionProfile,
) -> Result<ConnectionProfile, ProfileStoreError> {
    let id = profile.id.trim().to_string();
    if id.is_empty() {
        return Err(ProfileStoreError::InvalidProfile(
            "profile id must not be empty".to_string(),
        ));
    }
    let friendly_name = profile.friendly_name.trim().to_string();
    if friendly_name.is_empty() {
        return Err(ProfileStoreError::InvalidProfile(
            "profile friendly_name must not be empty".to_string(),
        ));
    }
    let host_address = profile.host_address.trim().to_string();
    if host_address.is_empty() {
        return Err(ProfileStoreError::InvalidProfile(
            "profile host_address must not be empty".to_string(),
        ));
    }
    profile.id = id;
    profile.friendly_name = friendly_name;
    profile.host_address = host_address;
    Ok(profile)
}

fn normalize_favorite_ids(profiles: &[ConnectionProfile], favorite_ids: &[String]) -> Vec<String> {
    let valid_ids: HashSet<&str> = profiles.iter().map(|profile| profile.id.trim()).collect();
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for id in favorite_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() && valid_ids.contains(trimmed) && seen.insert(trimmed.to_string()) {
            normalized.push(trimmed.to_string());
        }
    }
    normalized
}

fn find_profile_index(profiles: &[ConnectionProfile], trimmed_query: &str) -> Option<usize> {
    if let Some(index) = profiles
        .iter()
        .position(|profile| profile.id.trim() == trimmed_query)
    {
        return Some(index);
    }
    let query_lower = trimmed_query.to_lowercase();
    profiles
        .iter()
        .position(|profile| profile.friendly_name.trim().to_lowercase() == query_lower)
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), ProfileStoreError> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&parent).map_err(|source| ProfileStoreError::Io {
        path: parent.clone(),
        source,
    })?;
    let name = path
        .file_name()
        .ok_or_else(|| ProfileStoreError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                ErrorKind::InvalidInput,
                "profile store path has no file name",
            ),
        })?
        .to_string_lossy();
    let tmp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let write_result = (|| -> Result<(), ProfileStoreError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&tmp).map_err(|source| ProfileStoreError::Io {
            path: tmp.clone(),
            source,
        })?;
        file.write_all(bytes)
            .map_err(|source| ProfileStoreError::Io {
                path: tmp.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| ProfileStoreError::Io {
            path: tmp.clone(),
            source,
        })?;
        drop(file);
        fs::rename(&tmp, path).map_err(|source| ProfileStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "perigee-profile-store-{name}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample_profile(id: &str, name: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: id.to_string(),
            friendly_name: name.to_string(),
            group_name: "Lab".to_string(),
            host_address: host.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn test_profile_store_atomic_roundtrip_and_missing_file() {
        let dir = temp_dir("roundtrip");
        let store = ProfileStore::in_config_dir(&dir);

        assert!(!store.exists());
        let empty = store.load().expect("missing file should load default");
        assert_eq!(empty, ProfileCatalog::default());
        assert!(!store.exists(), "load() must not create a missing file");

        let p1 = sample_profile("prof-1", "Lab Node A", "192.0.2.10:4433");
        let p2 = sample_profile("prof-2", "Lab Node B", "192.0.2.11:4433");
        let catalog = ProfileCatalog {
            version: PROFILE_STORE_SCHEMA_VERSION,
            profiles: vec![p1.clone(), p2.clone()],
            favorite_ids: vec![
                "prof-2".to_string(),
                "prof-2".to_string(),
                "stale-id".to_string(),
            ],
        };

        store.save(&catalog).expect("save should succeed");
        assert!(store.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.path())
                .expect("metadata should succeed")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let tmp_leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir should succeed")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            tmp_leftovers.is_empty(),
            "unexpected .tmp files: {tmp_leftovers:?}"
        );

        let loaded = store.load().expect("load after save should succeed");
        assert_eq!(loaded.version, PROFILE_STORE_SCHEMA_VERSION);
        assert_eq!(loaded.profiles, vec![p1, p2]);
        assert_eq!(loaded.favorite_ids, vec!["prof-2".to_string()]);

        let corrupt_payload = "{ not valid json";
        fs::write(store.path(), corrupt_payload).expect("writing corrupt payload should succeed");
        let err = store.load().expect_err("corrupt JSON must return Parse");
        assert!(
            matches!(err, ProfileStoreError::Parse { .. }),
            "expected Parse error, got {err:?}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("corrupt file should remain readable"),
            corrupt_payload
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_profile_store_crud_lookup_and_validation() {
        let dir = temp_dir("crud");
        let store = ProfileStore::in_config_dir(&dir);

        let invalid_id = sample_profile("   ", "Valid Name", "192.0.2.10:4433");
        assert!(matches!(
            store.upsert(invalid_id),
            Err(ProfileStoreError::InvalidProfile(_))
        ));

        let invalid_name = sample_profile("prof-1", "   ", "192.0.2.10:4433");
        assert!(matches!(
            store.upsert(invalid_name),
            Err(ProfileStoreError::InvalidProfile(_))
        ));

        let invalid_host = sample_profile("prof-1", "Valid Name", "  ");
        assert!(matches!(
            store.upsert(invalid_host),
            Err(ProfileStoreError::InvalidProfile(_))
        ));

        let p1 = sample_profile("prof-1", "Workstation Alpha", "192.0.2.10:4433");
        let p2 = sample_profile("prof-2", "Workstation Beta", "192.0.2.20:4433");
        store.upsert(p1.clone()).expect("insert p1");
        store.upsert(p2.clone()).expect("insert p2");

        let colliding_name = sample_profile("prof-3", "workstation alpha", "192.0.2.30:4433");
        assert!(matches!(
            store.upsert(colliding_name),
            Err(ProfileStoreError::DuplicateProfile(_))
        ));

        let mut updated_p1 = p1.clone();
        updated_p1.host_address = "192.0.2.15:4433".to_string();
        store
            .upsert(updated_p1.clone())
            .expect("in-place update by id");
        let listed = store.list().expect("list profiles");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0], updated_p1);
        assert_eq!(listed[1], p2);

        assert_eq!(store.find_by_id_or_name("   ").expect("empty query"), None);
        assert_eq!(
            store.find_by_id_or_name("prof-1").expect("lookup by id"),
            Some(updated_p1.clone())
        );
        assert_eq!(
            store
                .find_by_id_or_name("WORKSTATION BETA")
                .expect("lookup by case-insensitive name"),
            Some(p2.clone())
        );

        assert!(store.set_favorite("prof-1", true).expect("set favorite"));
        assert_eq!(
            store.load().expect("load catalog").favorite_ids,
            vec!["prof-1".to_string()]
        );
        assert!(matches!(
            store.set_favorite("missing-id", true),
            Err(ProfileStoreError::NotFound(_))
        ));

        let removed = store
            .remove("workstation alpha")
            .expect("remove by case-insensitive name");
        assert_eq!(removed, updated_p1);
        assert!(
            store
                .load()
                .expect("load after remove")
                .favorite_ids
                .is_empty()
        );
        assert!(matches!(
            store.remove("prof-1"),
            Err(ProfileStoreError::NotFound(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_profile_store_import_export_and_default_config_dir() {
        let dir_a = temp_dir("export-a");
        let dir_b = temp_dir("import-b");
        let store_a = ProfileStore::in_config_dir(&dir_a);
        let store_b = ProfileStore::in_config_dir(&dir_b);

        let p1 = sample_profile("prof-1", "Build Server", "build.example.com:4433");
        let p2 = sample_profile("prof-2", "Staging Box", "192.0.2.40:4433");
        store_a.upsert(p1.clone()).expect("upsert p1");
        store_a.upsert(p2.clone()).expect("upsert p2");

        let exported = store_a.export_json().expect("export_json");
        let first_import = store_b
            .import_json(&exported)
            .expect("import_json into clean store");
        assert_eq!(first_import, vec![p1.clone(), p2.clone()]);
        assert_eq!(
            store_b.list().expect("list store_b"),
            vec![p1.clone(), p2.clone()]
        );

        let second_import = store_b
            .import_json(&exported)
            .expect("re-import should disambiguate");
        assert_eq!(second_import.len(), 2);
        assert_ne!(second_import[0].id, p1.id);
        assert_ne!(second_import[1].id, p2.id);
        assert_eq!(second_import[0].friendly_name, "Build Server (Imported)");
        assert_eq!(second_import[1].friendly_name, "Staging Box (Imported)");

        let third_import = store_b
            .import_json(&exported)
            .expect("third import should counter-disambiguate");
        assert_eq!(third_import[0].friendly_name, "Build Server (Imported 2)");
        assert_eq!(third_import[1].friendly_name, "Staging Box (Imported 2)");

        let bare_array = serde_json::to_string(&vec![sample_profile(
            "prof-bare",
            "Bare Node",
            "192.0.2.50:4433",
        )])
        .expect("serialize bare array");
        let imported_bare = store_b
            .import_json(&bare_array)
            .expect("import bare Vec<ConnectionProfile>");
        assert_eq!(imported_bare.len(), 1);
        assert_eq!(imported_bare[0].id, "prof-bare");
        assert_eq!(imported_bare[0].friendly_name, "Bare Node");

        let future_catalog = serde_json::json!({
            "version": PROFILE_STORE_SCHEMA_VERSION + 1,
            "profiles": [],
            "favorite_ids": []
        })
        .to_string();
        assert!(matches!(
            store_b.import_json(&future_catalog),
            Err(ProfileStoreError::UnsupportedSchemaVersion(v)) if v == PROFILE_STORE_SCHEMA_VERSION + 1
        ));

        let zero_catalog = serde_json::json!({
            "version": 0,
            "profiles": [],
            "favorite_ids": []
        })
        .to_string();
        assert!(matches!(
            store_b.import_json(&zero_catalog),
            Err(ProfileStoreError::UnsupportedSchemaVersion(0))
        ));

        // default_config_dir_with precedence: PERIGEE_CONFIG_DIR > XDG_CONFIG_HOME > HOME
        let explicit = default_config_dir_with(|key| match key {
            "PERIGEE_CONFIG_DIR" => Some("/custom/perigee".to_string()),
            "XDG_CONFIG_HOME" => Some("/xdg/config".to_string()),
            "HOME" => Some("/home/testuser".to_string()),
            _ => None,
        });
        assert_eq!(explicit, Some(PathBuf::from("/custom/perigee")));

        let xdg = default_config_dir_with(|key| match key {
            "PERIGEE_CONFIG_DIR" => Some("   ".to_string()),
            "XDG_CONFIG_HOME" => Some("/xdg/config".to_string()),
            "HOME" => Some("/home/testuser".to_string()),
            _ => None,
        });
        if cfg!(windows) {
            assert_eq!(xdg, None);
        } else {
            assert_eq!(xdg, Some(PathBuf::from("/xdg/config").join("perigee")));
        }

        let home = default_config_dir_with(|key| match key {
            "PERIGEE_CONFIG_DIR" => Some(String::new()),
            "XDG_CONFIG_HOME" => Some("  ".to_string()),
            "HOME" => Some("/home/testuser".to_string()),
            _ => None,
        });
        if cfg!(windows) {
            assert_eq!(home, None);
        } else {
            assert_eq!(
                home,
                Some(
                    PathBuf::from("/home/testuser")
                        .join(".config")
                        .join("perigee")
                )
            );
        }

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn test_save_rejects_duplicate_friendly_name_and_trims_fields() {
        let dir = temp_dir("save-trim-uniq");
        let store = ProfileStore::in_config_dir(&dir);

        let dup_catalog = ProfileCatalog {
            version: PROFILE_STORE_SCHEMA_VERSION,
            profiles: vec![
                sample_profile("prof-1", "Lab Host", "192.0.2.10:7845"),
                sample_profile("prof-2", "  lab host  ", "192.0.2.11:7845"),
            ],
            favorite_ids: Vec::new(),
        };
        assert!(matches!(
            store.save(&dup_catalog),
            Err(ProfileStoreError::DuplicateProfile(_))
        ));

        let padded_catalog = ProfileCatalog {
            version: PROFILE_STORE_SCHEMA_VERSION,
            profiles: vec![sample_profile(
                "  prof-1  ",
                "  Lab Host  ",
                "  192.0.2.10:7845  ",
            )],
            favorite_ids: vec!["  prof-1  ".to_string()],
        };
        store
            .save(&padded_catalog)
            .expect("save should normalize padded fields");
        let loaded = store.load().expect("load normalized catalog");
        assert_eq!(loaded.profiles[0].id, "prof-1");
        assert_eq!(loaded.profiles[0].friendly_name, "Lab Host");
        assert_eq!(loaded.profiles[0].host_address, "192.0.2.10:7845");
        assert_eq!(loaded.favorite_ids, vec!["prof-1".to_string()]);

        let updated = store
            .upsert(sample_profile(
                "  prof-1  ",
                "  Lab Host Renamed  ",
                "  192.0.2.10:7845  ",
            ))
            .expect("upsert should trim fields and keep favorite");
        assert_eq!(updated.id, "prof-1");
        assert_eq!(updated.friendly_name, "Lab Host Renamed");
        assert_eq!(updated.host_address, "192.0.2.10:7845");

        let reloaded = store.load().expect("reload after padded upsert");
        assert_eq!(reloaded.profiles.len(), 1);
        assert_eq!(reloaded.profiles[0], updated);
        assert_eq!(reloaded.favorite_ids, vec!["prof-1".to_string()]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_import_json_preserves_remapped_favorites_and_reports_import_parse_error() {
        let dir_a = temp_dir("import-fav-a");
        let dir_b = temp_dir("import-fav-b");
        let store_a = ProfileStore::in_config_dir(&dir_a);
        let store_b = ProfileStore::in_config_dir(&dir_b);

        let p1 = sample_profile("prof-1", "Alpha Node", "192.0.2.10:7845");
        let p2 = sample_profile("prof-2", "Beta Node", "192.0.2.20:7845");
        store_a.upsert(p1.clone()).expect("upsert p1 in store_a");
        store_a.upsert(p2.clone()).expect("upsert p2 in store_a");
        store_a
            .set_favorite("prof-1", true)
            .expect("favorite p1 in store_a");

        // Pre-populate store_b with a colliding profile id ("prof-1") so import must reassign UUID.
        let existing = sample_profile("prof-1", "Existing Local", "192.0.2.99:7845");
        store_b
            .upsert(existing.clone())
            .expect("upsert colliding profile in store_b");

        let exported = store_a.export_json().expect("export store_a");
        let imported = store_b
            .import_json(&exported)
            .expect("import into store_b with colliding id");
        assert_eq!(imported.len(), 2);
        let remapped_p1_id = imported[0].id.clone();
        assert_ne!(remapped_p1_id, "prof-1");
        assert_eq!(imported[1].id, "prof-2");

        let catalog_b = store_b.load().expect("load store_b after import");
        assert_eq!(catalog_b.favorite_ids, vec![remapped_p1_id]);

        // Dangling favorite IDs in an imported catalog are ignored without failing.
        let payload_with_dangling = serde_json::json!({
            "version": PROFILE_STORE_SCHEMA_VERSION,
            "profiles": [sample_profile("  prof-3  ", "  Gamma Node  ", "  192.0.2.30:7845  ")],
            "favorite_ids": ["  prof-3  ", "nonexistent-id", "prof-3"]
        })
        .to_string();
        let imported_dangling = store_b
            .import_json(&payload_with_dangling)
            .expect("import with dangling favorite");
        assert_eq!(imported_dangling[0].id, "prof-3");
        assert_eq!(imported_dangling[0].friendly_name, "Gamma Node");
        assert_eq!(imported_dangling[0].host_address, "192.0.2.30:7845");
        let catalog_b = store_b.load().expect("load store_b after second import");
        assert_eq!(catalog_b.favorite_ids.len(), 2);
        assert_eq!(catalog_b.favorite_ids[1], "prof-3");

        // Malformed JSON must return ImportParse, not Parse referencing self.path.
        for bad_json in ["{ not valid json", "[{\"bad\": true}]", "42"] {
            let err = store_b
                .import_json(bad_json)
                .expect_err("malformed import JSON must fail");
            assert!(
                matches!(err, ProfileStoreError::ImportParse { .. }),
                "expected ImportParse for {bad_json:?}, got {err:?}"
            );
            assert!(
                !err.to_string()
                    .contains(&store_b.path().display().to_string()),
                "ImportParse error must not attribute failure to store path: {err}"
            );
        }

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn test_set_favorite_unfavorites_legacy_whitespace_padded_profile_id() {
        let dir = temp_dir("legacy-padded-favorite");
        fs::create_dir_all(&dir).expect("create temp dir");
        let store = ProfileStore::in_config_dir(&dir);

        let raw_catalog = serde_json::json!({
            "version": PROFILE_STORE_SCHEMA_VERSION,
            "profiles": [sample_profile("  prof-legacy  ", "Legacy Host", "192.0.2.60:7845")],
            "favorite_ids": ["  prof-legacy  "]
        });
        fs::write(
            store.path(),
            serde_json::to_string_pretty(&raw_catalog).expect("serialize raw catalog"),
        )
        .expect("write raw profiles.json");

        let loaded = store.load().expect("load legacy catalog");
        assert_eq!(loaded.favorite_ids, vec!["prof-legacy".to_string()]);

        let unfavorited = store
            .set_favorite("prof-legacy", false)
            .expect("unfavorite legacy padded profile");
        assert!(!unfavorited);
        assert!(
            store
                .load()
                .expect("reload after unfavorite")
                .favorite_ids
                .is_empty()
        );

        let refavorited = store
            .set_favorite("  prof-legacy  ", true)
            .expect("re-favorite with padded id");
        assert!(refavorited);
        assert_eq!(
            store.load().expect("reload after re-favorite").favorite_ids,
            vec!["prof-legacy".to_string()]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_remove_clears_favorite_for_legacy_whitespace_padded_profile_id() {
        let dir = temp_dir("legacy-padded-remove");
        fs::create_dir_all(&dir).expect("create temp dir");
        let store = ProfileStore::in_config_dir(&dir);

        let raw_catalog = serde_json::json!({
            "version": PROFILE_STORE_SCHEMA_VERSION,
            "profiles": [sample_profile("  prof-del  ", "Delete Host", "192.0.2.61:7845")],
            "favorite_ids": ["prof-del"]
        });
        fs::write(
            store.path(),
            serde_json::to_string_pretty(&raw_catalog).expect("serialize raw catalog"),
        )
        .expect("write raw profiles.json");

        let removed = store
            .remove("prof-del")
            .expect("remove legacy padded profile");
        assert_eq!(removed.id.trim(), "prof-del");

        let reloaded = store.load().expect("reload after remove");
        assert!(reloaded.profiles.is_empty());
        assert!(reloaded.favorite_ids.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_import_json_rejects_scalar_values_without_panicking() {
        let dir = temp_dir("import-scalar-reject");
        let store = ProfileStore::in_config_dir(&dir);

        for scalar in ["\"scalar\"", "42", "null"] {
            let err = store
                .import_json(scalar)
                .expect_err("scalar JSON must fail import without panicking");
            assert!(
                matches!(err, ProfileStoreError::ImportParse { .. }),
                "expected ImportParse for {scalar}, got {err:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
