//! Local persistent storage for peer profiles and OS Credential Keychain.

use crate::AppError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const KEYRING_SERVICE: &str = "dev.orchardpane.app";
const PAIRING_KEYRING_SERVICE: &str = "dev.orchardpane.app.pairing";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedPeerProfile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub os_kind: String,
    pub protocol: String,
    pub width: u16,
    pub height: u16,
    pub rtt_ms: Option<f64>,
    pub saved_username: Option<String>,
    pub has_saved_password: bool,
    pub is_favorite: bool,
    pub last_connected_at: Option<i64>,
}

fn config_directory() -> PathBuf {
    let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push("orchardpane");
    if let Err(e) = fs::create_dir_all(&dir) {
        tracing::warn!(error = %e, path = %dir.display(), "Failed to create config directory");
    }
    dir
}

fn get_peers_file_path() -> PathBuf {
    config_directory().join("peers.json")
}

pub(crate) fn load_saved_peers() -> Vec<SavedPeerProfile> {
    let path = get_peers_file_path();
    if !path.exists() {
        return Vec::new();
    }
    match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "Failed to read peers.json");
            Vec::new()
        }
    }
}

pub(crate) fn save_saved_peers(peers: &[SavedPeerProfile]) -> Result<(), AppError> {
    let path = get_peers_file_path();
    let json = serde_json::to_string_pretty(peers)
        .map_err(|error| AppError::Message(format!("serialize peers: {error}")))?;
    fs::write(&path, json).map_err(|source| AppError::Io {
        context: format!("write {}", path.display()),
        source,
    })
}

fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            tracing::warn!(%error, path = %path.display(), "Failed to restrict file permissions");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Path of the host identity used when this app hosts a stream.
#[cfg(target_os = "windows")]
pub(crate) fn host_identity_path() -> PathBuf {
    config_directory().join("host-identity.key")
}

fn client_id_path() -> PathBuf {
    config_directory().join("client-id")
}

/// Loads the per-installation client id, creating it on first use.
pub(crate) fn load_or_create_client_id() -> Result<String, AppError> {
    let path = client_id_path();
    if let Ok(existing) = fs::read_to_string(&path) {
        let existing = existing.trim();
        if orchardpane_pairing::validate_client_id(existing).is_ok() {
            return Ok(existing.to_string());
        }
    }
    let client_id = orchardpane_pairing::generate_client_id();
    fs::write(&path, &client_id).map_err(|source| AppError::Io {
        context: format!("write {}", path.display()),
        source,
    })?;
    restrict_file(&path);
    Ok(client_id)
}

fn legacy_pairings_file_path() -> PathBuf {
    config_directory().join("pairings.json")
}

/// Keychain account name for one host's pairing code.
fn pairing_keyring_account(address: &str) -> String {
    format!("pairing:{address}")
}

fn pairing_keyring_entry(address: &str) -> Result<keyring::Entry, AppError> {
    keyring::Entry::new(PAIRING_KEYRING_SERVICE, &pairing_keyring_account(address))
        .map_err(|error| AppError::Message(format!("open pairing keychain entry: {error}")))
}

fn store_pairing_code(address: &str, code: &str) -> Result<(), AppError> {
    pairing_keyring_entry(address)?
        .set_password(code)
        .map_err(|error| AppError::Message(format!("store pairing code: {error}")))
}

/// Moves any pre-keychain `pairings.json` entries into the OS keychain and
/// removes the plaintext file. Runs before reads and writes so an upgrade never
/// leaves a bearer token on disk.
fn migrate_legacy_pairings() -> Result<(), AppError> {
    let path = legacy_pairings_file_path();
    if !path.exists() {
        return Ok(());
    }
    let contents = fs::read_to_string(&path).map_err(|source| AppError::Io {
        context: format!("read {}", path.display()),
        source,
    })?;
    let map: HashMap<String, String> = serde_json::from_str(&contents)
        .map_err(|error| AppError::Message(format!("parse legacy pairings: {error}")))?;
    for (address, code) in &map {
        let entry = pairing_keyring_entry(address)?;
        match entry.get_password() {
            Ok(_) => {}
            Err(keyring::Error::NoEntry) => store_pairing_code(address, code)?,
            Err(error) => {
                return Err(AppError::Message(format!(
                    "read pairing code from keychain during migration: {error}"
                )));
            }
        }
    }
    fs::remove_file(&path).map_err(|source| AppError::Io {
        context: format!("remove legacy {}", path.display()),
        source,
    })?;
    Ok(())
}

/// Loads the stored pairing code for one `host:port`, if present.
///
/// A keychain failure is an error; there is no plaintext fallback.
pub(crate) fn load_pairing_code(address: &str) -> Result<Option<String>, AppError> {
    migrate_legacy_pairings()?;
    let entry = pairing_keyring_entry(address)?;
    match entry.get_password() {
        Ok(code) => Ok(Some(code)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(AppError::Message(format!(
            "read pairing code from keychain: {error}"
        ))),
    }
}

/// Persists the pairing code returned by a v2 enrolment in the OS keychain.
pub(crate) fn save_pairing_code(address: &str, code: &str) -> Result<(), AppError> {
    migrate_legacy_pairings()?;
    store_pairing_code(address, code)
}

pub(crate) fn save_keyring_password(peer_id: &str, password: &str) -> Result<(), AppError> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, peer_id)
        .map_err(|error| AppError::Message(format!("open keychain entry: {error}")))?;
    entry
        .set_password(password)
        .map_err(|error| AppError::Message(format!("store password: {error}")))
}

pub(crate) fn get_keyring_password(peer_id: &str) -> Result<Option<String>, AppError> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, peer_id)
        .map_err(|error| AppError::Message(format!("open keychain entry: {error}")))?;
    match entry.get_password() {
        Ok(pwd) => Ok(Some(pwd)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => {
            tracing::warn!(%peer_id, error = %e, "Failed to get password from keyring");
            Ok(None)
        }
    }
}

pub(crate) fn delete_keyring_password(peer_id: &str) -> Result<(), AppError> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, peer_id)
        .map_err(|error| AppError::Message(format!("open keychain entry: {error}")))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => {
            tracing::warn!(%peer_id, error = %e, "Failed to delete password from keyring");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn pairing_keyring_account_namespaces_and_round_trips_the_address() {
        let address = "192.168.1.50:5901";
        let account = pairing_keyring_account(address);
        assert_eq!(account, "pairing:192.168.1.50:5901");
        assert_eq!(account.strip_prefix("pairing:"), Some(address));
        assert_ne!(
            pairing_keyring_account(address),
            pairing_keyring_account("192.168.1.50:5902")
        );
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_saved_peer_profile_serialization() {
        let profile = SavedPeerProfile {
            id: "peer-test-1".into(),
            name: "Living Room PC".into(),
            host: "192.168.1.50".into(),
            port: 5900,
            os_kind: "windows".into(),
            protocol: "rfb".into(),
            width: 2560,
            height: 1440,
            rtt_ms: Some(1.2),
            saved_username: Some("gamer".into()),
            has_saved_password: true,
            is_favorite: true,
            last_connected_at: Some(1_729_000_000),
        };
        let json = serde_json::to_string(&profile).expect("serialize profile");
        assert!(json.contains("\"osKind\":\"windows\""));
        assert!(json.contains("\"hasSavedPassword\":true"));

        let deserialized: SavedPeerProfile =
            serde_json::from_str(&json).expect("deserialize profile");
        assert_eq!(deserialized.id, "peer-test-1");
        assert_eq!(deserialized.name, "Living Room PC");
        assert_eq!(deserialized.width, 2560);
    }
}
