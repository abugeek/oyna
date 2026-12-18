//! Device identity and trust storage for the Rust Mac host.
//!
//! `oyna-core` never stores the Ed25519 identity key in the clear: it asks the
//! platform to *seal* it under a wrapping key. This module is that platform for
//! the Mac CLI host, and it is deliberately the same scheme the Swift host and
//! the Mac viewer use (`apple-client-core/Sources/OynaStreamCore/CoreDevice.swift`),
//! so a directory written by one host opens unchanged in the other:
//!
//! - the wrapping key is 32 random bytes in the login Keychain, generic-password
//!   class, service `oyna.abugeek.device`, account `wrap-v1`;
//! - where the Keychain cannot be used (SSH, headless, no login keychain) the
//!   same 32 bytes live in `wrapping.key` in the identity directory, mode 0600;
//! - sealing is AES-256-GCM with a 12-byte random nonce and CryptoKit's
//!   `combined` layout (`nonce || ciphertext || tag`), so `identity.sealed` and
//!   `trust.sealed` are byte-compatible in both directions.
//!
//! A failure to *unseal* an existing identity is never a reason to create a new
//! one: `oyna_core::Identity::load_or_create` already refuses that, because a
//! new key would silently drop this Mac out of every group it belongs to.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oyna_core::{DeviceId, KeyStore, KeyStoreError, Platform, TrustedDevice};
use oyna_device::DeviceRuntime;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};

/// Keychain service name; shared with the Swift host and the Mac viewer.
pub const KEYCHAIN_SERVICE: &str = "oyna.abugeek.device";
/// Keychain account name; `wrap-v1` is the only format in use.
pub const KEYCHAIN_ACCOUNT: &str = "wrap-v1";
/// `errSecItemNotFound` from `SecBase.h`.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25_300;
/// How long a Keychain call may wait for a person to approve access.
///
/// The login Keychain holds the Swift host's wrapping key behind an access
/// prompt. With nobody at the Mac (locked screen, SSH, launchd) that prompt is
/// never answered and the call blocks forever, so it gets a bounded wait and a
/// message that says what to do instead.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(15);

/// File holding the wrapping key when the Keychain is unavailable.
const KEY_FILE: &str = "wrapping.key";
/// AES-256 key length.
const KEY_LEN: usize = 32;
/// AES-GCM nonce length, the length CryptoKit's combined box carries.
const NONCE_LEN: usize = 12;

/// Where the wrapping key came from, for one log line at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// The login Keychain item the Swift host created.
    Keychain,
    /// The mode-0600 `wrapping.key` file.
    File,
}

impl KeySource {
    /// A short human-readable name for logs.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keychain => "login Keychain (oyna.abugeek.device/wrap-v1)",
            Self::File => "wrapping.key (0600)",
        }
    }
}

/// The identity directory the menu-bar app and the CLI use.
///
/// `oyna-host` uses this when `--device-dir` is not given, so a host started
/// with no identity flags still serves TLS and shares the app's trust store.
#[must_use]
pub fn default_device_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    device_dir_in(&home)
}

/// [`default_device_dir`] with the home directory supplied, for tests.
#[must_use]
pub fn device_dir_in(home: &Path) -> PathBuf {
    let new_dir = home.join("Library/Application Support/oyna.abugeek.macos/device");
    let legacy_dir = home.join("Library/Application Support/dev.oyna.hostapp/device");
    if !new_dir.exists() && legacy_dir.exists() {
        let _ = copy_dir_recursive(&legacy_dir, &new_dir);
    }
    new_dir
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            let _ = std::fs::copy(&from, &to);
        }
    }
    Ok(())
}

/// Which store to take the wrapping key from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyStoreChoice {
    /// The login Keychain, falling back to `wrapping.key` when it holds none.
    #[default]
    Auto,
    /// Only `wrapping.key`; for rigs and headless runs where the Keychain
    /// prompt cannot be answered.
    File,
}

/// Seals and unseals core secrets with the Keychain or file wrapping key.
#[derive(Debug)]
pub struct MacKeyStore {
    key: [u8; KEY_LEN],
    source: KeySource,
}

impl MacKeyStore {
    /// Opens (or creates) the wrapping key for `device_dir`.
    ///
    /// The Keychain is preferred because that is what the Swift host used; the
    /// file is only consulted when the Keychain holds no key, or when the
    /// Keychain exists but cannot be read *and* the directory already carries a
    /// `wrapping.key`. Sealing a new key beside an existing identity by either
    /// store would make that identity unusable, so it is never done.
    ///
    /// # Errors
    ///
    /// A message when neither store can provide a 32-byte key.
    pub fn open(device_dir: &Path, choice: KeyStoreChoice) -> Result<Self, String> {
        if choice == KeyStoreChoice::File {
            let key_file = device_dir.join(KEY_FILE);
            if !key_file.exists() && sealed_identity_exists(device_dir) {
                // The identity was sealed under the login Keychain. Copy that
                // key once, so the person at the Mac answers the Keychain
                // prompt a single time and every later start uses the file.
                if let Ok(Some(key)) = keychain_key() {
                    ensure_dir(device_dir)?;
                    write_key_file(&key_file, &key)?;
                    tracing::warn!(
                        path = %key_file.display(),
                        "migrated the wrapping key out of the Keychain; later starts use the file"
                    );
                    return Ok(Self {
                        key,
                        source: KeySource::File,
                    });
                }
            }
            return Self::open_file(device_dir);
        }
        let key_file = device_dir.join(KEY_FILE);
        match keychain_key() {
            Ok(Some(key)) => {
                return Ok(Self {
                    key,
                    source: KeySource::Keychain,
                });
            }
            Ok(None) => {}
            // A Keychain that exists but cannot be read must not be replaced by
            // a fresh file key when an identity is already sealed under it.
            // With no sealed identity yet, falling back cannot orphan anything.
            Err(error) if !key_file.exists() && sealed_identity_exists(device_dir) => {
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Keychain unavailable; falling back to the identity directory"
                );
            }
        }
        if key_file.exists() {
            return Ok(Self {
                key: read_key_file(&key_file)?,
                source: KeySource::File,
            });
        }
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| "no randomness available for the wrapping key".to_owned())?;
        match create_keychain_key(key) {
            Ok(()) => Ok(Self {
                key,
                source: KeySource::Keychain,
            }),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "storing the wrapping key in the Keychain failed; writing wrapping.key"
                );
                ensure_dir(device_dir)?;
                write_key_file(&key_file, &key)?;
                Ok(Self {
                    key,
                    source: KeySource::File,
                })
            }
        }
    }

    /// Opens or creates `wrapping.key` and never touches the Keychain.
    ///
    /// # Errors
    ///
    /// A message when the file cannot be read, created or is the wrong size.
    pub fn open_file(device_dir: &Path) -> Result<Self, String> {
        let key_file = device_dir.join(KEY_FILE);
        if key_file.exists() {
            return Ok(Self {
                key: read_key_file(&key_file)?,
                source: KeySource::File,
            });
        }
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| "no randomness available for the wrapping key".to_owned())?;
        ensure_dir(device_dir)?;
        write_key_file(&key_file, &key)?;
        Ok(Self {
            key,
            source: KeySource::File,
        })
    }

    /// Where this store's key came from.
    #[must_use]
    pub const fn source(&self) -> KeySource {
        self.source
    }

    fn cipher(&self) -> Result<LessSafeKey, KeyStoreError> {
        let unbound = UnboundKey::new(&AES_256_GCM, &self.key)
            .map_err(|_| KeyStoreError::Unavailable("AES-256-GCM key rejected".to_owned()))?;
        Ok(LessSafeKey::new(unbound))
    }
}

impl KeyStore for MacKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        let cipher = self.cipher()?;
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| KeyStoreError::Unavailable("no randomness available".to_owned()))?;
        let mut sealed = plaintext.to_vec();
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut sealed,
            )
            .map_err(|_| KeyStoreError::Unavailable("AES-GCM seal failed".to_owned()))?;
        // CryptoKit's `AES.GCM.SealedBox.combined`: nonce, ciphertext, tag.
        let mut combined = Vec::with_capacity(NONCE_LEN + sealed.len());
        combined.extend_from_slice(&nonce);
        combined.extend_from_slice(&sealed);
        Ok(combined)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        if sealed.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return Err(KeyStoreError::Rejected);
        }
        let (nonce, body) = sealed.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce);
        let cipher = self.cipher()?;
        let mut body = body.to_vec();
        let plaintext = cipher
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::empty(),
                &mut body,
            )
            .map_err(|_| KeyStoreError::Rejected)?;
        Ok(plaintext.to_vec())
    }

    fn authenticate(&self, _reason: &str) -> Result<(), KeyStoreError> {
        // The CLI host has no UI of its own and is usually launched from a
        // terminal or launchd. The Keychain item is already bound to this device
        // (`AfterFirstUnlockThisDeviceOnly`), which is the same guarantee the
        // Swift host's file fallback makes; the menu-bar app supplies the
        // LocalAuthentication prompt through `host-ffi` instead.
        Ok(())
    }
}

/// Runs a Keychain call on its own thread so a stuck approval prompt cannot
/// hang the host.
fn with_keychain_timeout<T, F>(what: &str, call: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    if let Err(error) = std::thread::Builder::new()
        .name("oyna-keychain".to_owned())
        .spawn(move || {
            let _ = tx.send(call());
        })
    {
        return Err(format!("cannot start the Keychain thread: {error}"));
    }
    match rx.recv_timeout(KEYCHAIN_TIMEOUT) {
        Ok(result) => result,
        Err(_) => Err(format!(
            "{what} did not answer within {} s: the login Keychain is waiting for someone to \
             approve the access prompt (a locked screen never shows it). Sign in and approve it, \
             or pass --file-keystore / use a device directory that has wrapping.key",
            KEYCHAIN_TIMEOUT.as_secs()
        )),
    }
}

/// Reads the wrapping key from the login Keychain.
///
/// `Ok(None)` means the item does not exist yet; an error means it exists but
/// could not be read, which must not be papered over with a fresh key.
fn keychain_key() -> Result<Option<[u8; KEY_LEN]>, String> {
    with_keychain_timeout("the Keychain read", || {
        use security_framework::passwords::{PasswordOptions, generic_password};
        match generic_password(PasswordOptions::new_generic_password(
            KEYCHAIN_SERVICE,
            KEYCHAIN_ACCOUNT,
        )) {
            Ok(bytes) if bytes.len() == KEY_LEN => {
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                Ok(Some(key))
            }
            Ok(bytes) => Err(format!(
                "Keychain item {KEYCHAIN_SERVICE}/{KEYCHAIN_ACCOUNT} holds {} bytes, expected \
                 {KEY_LEN}",
                bytes.len()
            )),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(format!(
                "Keychain item {KEYCHAIN_SERVICE}/{KEYCHAIN_ACCOUNT} cannot be read ({error})"
            )),
        }
    })
}

/// Stores a fresh wrapping key in the login Keychain.
fn create_keychain_key(key: [u8; KEY_LEN]) -> Result<(), String> {
    with_keychain_timeout("the Keychain write", move || {
        use security_framework::passwords::set_generic_password;
        set_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, &key).map_err(|error| {
            format!("cannot store the wrapping key in the login Keychain ({error})")
        })
    })
}

/// Creates `device_dir` with mode 0700, like the other identity directories.
fn ensure_dir(device_dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(device_dir)
        .map_err(|error| format!("cannot create {}: {error}", device_dir.display()))?;
    if let Err(error) = std::fs::set_permissions(device_dir, std::fs::Permissions::from_mode(0o700))
    {
        tracing::warn!(%error, directory = %device_dir.display(), "could not tighten the identity directory");
    }
    Ok(())
}

/// Whether an identity is already sealed in `device_dir`.
fn sealed_identity_exists(device_dir: &Path) -> bool {
    device_dir.join("identity.sealed").exists()
}

/// Reads `wrapping.key` and checks its length.
fn read_key_file(path: &Path) -> Result<[u8; KEY_LEN], String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() != KEY_LEN {
        return Err(format!(
            "{} holds {} bytes, expected {KEY_LEN}",
            path.display(),
            bytes.len()
        ));
    }
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Writes `wrapping.key` atomically with mode 0600.
fn write_key_file(path: &Path, key: &[u8; KEY_LEN]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    file.write_all(key)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Opens this Mac's device identity and trust store in `device_dir`.
///
/// # Errors
///
/// A message when the wrapping key, the identity or the trust store cannot be
/// opened; an identity that exists and cannot be unsealed is reported, never
/// replaced.
pub fn open_runtime(
    device_dir: &Path,
    name: &str,
    choice: KeyStoreChoice,
) -> Result<(DeviceRuntime, KeySource), String> {
    let store = MacKeyStore::open(device_dir, choice)
        .map_err(|error| format!("device identity in {}: {error}", device_dir.display()))?;
    let source = store.source();
    let runtime = DeviceRuntime::open(device_dir, Arc::new(store), name, Platform::MacOs)
        .map_err(|error| format!("device identity in {}: {error}", device_dir.display()))?;
    Ok((runtime, source))
}

/// The devices this host trusts, for `--list-devices`.
///
/// # Errors
///
/// A message when the trust store lock is poisoned.
pub fn list_devices(runtime: &DeviceRuntime) -> Result<Vec<TrustedDevice>, String> {
    let trust = runtime
        .trust()
        .lock()
        .map_err(|_| "trust store lock poisoned".to_owned())?;
    Ok(trust.devices())
}

/// One `--list-devices` line: `name<TAB>platform<TAB>paired|introduced<TAB>permissions`.
#[must_use]
pub fn describe_device(device: &TrustedDevice) -> String {
    let origin = if device.introduced_by.is_none() {
        "paired"
    } else {
        "introduced"
    };
    format!(
        "{}\t{:?}\t{}\t{:?}",
        device.name, device.platform, origin, device.permissions
    )
}

/// Revokes the trusted device named `name`, signing the record so the rest of
/// the group learns about it on the next session.
///
/// # Errors
///
/// A message when no device has that name or the store refuses the change.
pub fn revoke_device(runtime: &DeviceRuntime, name: &str) -> Result<DeviceId, String> {
    let (key, device_id) = {
        let trust = runtime
            .trust()
            .lock()
            .map_err(|_| "trust store lock poisoned".to_owned())?;
        // Names repeat ("iPhone"), so refuse to guess: revoking the first
        // match could cut off the wrong device and leave the right one in.
        let mut matches = trust
            .devices()
            .into_iter()
            .filter(|device| device.name == name || device.display_name() == name);
        let device = matches
            .next()
            .ok_or_else(|| format!("no trusted device named {name}"))?;
        if matches.next().is_some() {
            return Err(format!(
                "more than one trusted device is named {name}; rename one first"
            ));
        }
        (device.public_key, device.device_id())
    };
    let mut trust = runtime
        .trust()
        .lock()
        .map_err(|_| "trust store lock poisoned".to_owned())?;
    trust
        .revoke(&key, runtime.identity(), now_secs())
        .map_err(|error| format!("revoke {name}: {error}"))?;
    Ok(device_id)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A store bound to a fixed key, so the tests never touch the Keychain.
    fn fixed(key: [u8; KEY_LEN]) -> MacKeyStore {
        MacKeyStore {
            key,
            source: KeySource::File,
        }
    }

    #[test]
    fn sealed_box_is_crypto_kit_combined_layout() {
        let store = fixed([7u8; KEY_LEN]);
        let plaintext = b"identity pkcs8 bytes";
        let sealed = store.seal(plaintext).expect("seal");
        // 12-byte nonce + ciphertext + 16-byte tag, and the plaintext does not
        // appear in the box: this is CryptoKit's `combined`, not a copy.
        assert_eq!(sealed.len(), NONCE_LEN + plaintext.len() + 16);
        assert!(
            !sealed
                .windows(plaintext.len())
                .any(|window| window == plaintext),
            "the sealed box must not carry the plaintext"
        );
        assert_eq!(store.unseal(&sealed).expect("unseal"), plaintext);
    }

    /// A box produced by CryptoKit on this Mac:
    ///
    /// ```swift
    /// let key = SymmetricKey(data: Data(repeating: 7, count: 32))
    /// let plaintext = Data("oyna identity pkcs8 fixture".utf8)
    /// let sealed = try AES.GCM.seal(plaintext, using: key).combined!
    /// ```
    ///
    /// `identity.sealed` and `trust.sealed` in a directory the Swift host wrote
    /// are this exact shape, so unsealing this fixture is the compatibility
    /// check that matters: a Swift-written identity opens here, and the one this
    /// store writes opens in `CoreDevice`.
    #[test]
    fn a_crypto_kit_box_unseals_here() {
        let fixture: [u8; 64] = [
            0xe5, 0xa6, 0x98, 0x05, 0xf3, 0x6c, 0xf8, 0x5b, 0x70, 0x9d, 0x13, 0x7a, 0x64, 0x90,
            0xfe, 0x25, 0x19, 0x4b, 0x9c, 0x60, 0x65, 0xd5, 0x44, 0xc5, 0x9c, 0x13, 0x41, 0x86,
            0x51, 0x2e, 0x4d, 0x19, 0xc8, 0x83, 0x1b, 0x43, 0x63, 0x3a, 0xa7, 0x78, 0x98, 0xa6,
            0x17, 0xc8, 0xe0, 0x83, 0x1a, 0x3c, 0x17, 0x30, 0x6c, 0x0e, 0x4e, 0x30, 0xb9, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let store = fixed([7u8; KEY_LEN]);
        let plaintext = store.unseal(&fixture[..55]).expect("CryptoKit box");
        assert_eq!(plaintext, b"oyna identity pkcs8 fixture");
    }

    #[test]
    fn a_different_key_cannot_unseal() {
        let sealed = fixed([1u8; KEY_LEN]).seal(b"s3cret").expect("seal");
        assert!(matches!(
            fixed([2u8; KEY_LEN]).unseal(&sealed),
            Err(KeyStoreError::Rejected)
        ));
    }

    #[test]
    fn truncated_or_tampered_boxes_are_rejected() {
        let store = fixed([3u8; KEY_LEN]);
        let sealed = store.seal(b"abc").expect("seal");
        assert!(matches!(
            store.unseal(&sealed[..NONCE_LEN + 4]),
            Err(KeyStoreError::Rejected)
        ));
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(matches!(
            store.unseal(&tampered),
            Err(KeyStoreError::Rejected)
        ));
        assert!(matches!(store.unseal(&[]), Err(KeyStoreError::Rejected)));
    }

    #[test]
    fn seal_uses_a_fresh_nonce_every_time() {
        let store = fixed([9u8; KEY_LEN]);
        let first = store.seal(b"same").expect("seal");
        let second = store.seal(b"same").expect("seal");
        assert_ne!(first[..NONCE_LEN], second[..NONCE_LEN]);
        assert_ne!(first, second);
    }

    #[test]
    fn file_key_round_trips_and_is_mode_0600() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!(
            "oyna-keystore-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let key = [5u8; KEY_LEN];
        write_key_file(&dir.join(KEY_FILE), &key).expect("write");
        let mode = std::fs::metadata(dir.join(KEY_FILE))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_key_file(&dir.join(KEY_FILE)).expect("read"), key);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_store_reopens_the_same_identity() {
        let dir = std::env::temp_dir().join(format!(
            "oyna-identity-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (first, source) =
            open_runtime(&dir, "test host", KeyStoreChoice::File).expect("first open");
        assert_eq!(source, KeySource::File);
        let id = first.identity().device_id();
        assert_eq!(first.name(), "test host");
        assert_eq!(first.platform(), Platform::MacOs);
        drop(first);
        let (second, _) = open_runtime(&dir, "test host", KeyStoreChoice::File)
            .expect("the sealed identity reopens");
        assert_eq!(second.identity().device_id(), id);
        assert_eq!(list_devices(&second).expect("trust store").len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_device_dir_is_the_mac_apps_shared_identity() {
        assert_eq!(
            device_dir_in(Path::new("/Users/example")),
            PathBuf::from("/Users/example/Library/Application Support/oyna.abugeek.macos/device")
        );
        assert_eq!(KEYCHAIN_SERVICE, "oyna.abugeek.device");
        assert_eq!(KEYCHAIN_ACCOUNT, "wrap-v1");
    }
}
