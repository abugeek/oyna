//! Anonymous, daily-rotating advertising (plan 14 section A).
//!
//! A stranger on the same network must learn nothing personal and nothing that
//! links this machine across days. The only advertisement is a random 32-byte
//! **advertising key**, sealed with the identity's [`KeyStore`], and the
//! **resolvable id** (`rid`) derived from it for the current UTC day:
//!
//! ```text
//! tag = HMAC-SHA256(advertising key, day as u64 big-endian)
//! rid = tag[0..8]
//! ```
//!
//! `day` is the number of whole UTC days since 1970-01-01, so the value changes
//! at midnight UTC and a stranger who watches for a week sees seven unrelated
//! 8-byte values. The 4-character label code ("`7F2K`") is base32 of the first
//! 20 bits of `rid`, so anyone holding the public `rid` — the host itself, or a
//! stranger — derives the same code without learning anything else.
//!
//! Devices that trust each other learn the key inside the authenticated OYN1
//! session (type 29 `ADV_KEY`, plan 14 PR2's wire addition) and store it with
//! the device record. A viewer then compares each scan's `rid` with today's and
//! yesterday's value for every trusted device, which is how a scan just after
//! midnight still resolves. This mirrors Bluetooth's resolvable private
//! addresses.
//!
//! The host name the operating system publishes is outside this module's
//! control; plan 14 section A calls that limit out honestly.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

use crate::error::Error;
use crate::identity::write_atomically;
use crate::keystore::KeyStore;
use crate::trust::TrustedDevice;

/// Length of an advertising key, in bytes.
pub const ADVERTISING_KEY_LEN: usize = 32;
/// Length of a resolvable id: the first 8 bytes of the daily HMAC.
pub const RID_LEN: usize = 8;
/// Characters in a label code.
pub const LABEL_LEN: usize = 4;
/// File the advertising key is sealed into, next to `identity.sealed`.
pub const ADVERTISING_FILE: &str = "advertising.sealed";
/// Seconds in a UTC day.
const DAY_SECS: u64 = 86_400;

/// Crockford base32: no `I`, `L`, `O` or `U`, so a code read aloud is never
/// ambiguous.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// This installation's random advertising key.
///
/// The key is created once, sealed with the same [`KeyStore`] as the identity,
/// and never regenerated: a lost key makes this device unresolvable to its own
/// devices, exactly as a new identity would make it untrusted. Never put it in
/// a log, a TXT record or an unauthenticated message.
#[derive(Clone, PartialEq, Eq)]
pub struct AdvertisingKey([u8; ADVERTISING_KEY_LEN]);

impl std::fmt::Debug for AdvertisingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdvertisingKey(redacted)")
    }
}

impl AdvertisingKey {
    /// Loads the advertising key sealed in `data_dir`, creating it on first use.
    ///
    /// A file that exists but cannot be unsealed is an error, never a reason to
    /// generate a new key: that would silently make this device unresolvable
    /// to every device that trusted it.
    pub fn load_or_create(store: &dyn KeyStore, data_dir: &Path) -> Result<Self, Error> {
        let path = data_dir.join(ADVERTISING_FILE);
        if path.exists() {
            let sealed = fs::read(&path)?;
            let plain = store.unseal(&sealed).map_err(|error| {
                tracing::error!(%error, path = %path.display(), "cannot unseal the advertising key");
                Error::AdvertisingUnusable(path.display().to_string())
            })?;
            let key: [u8; ADVERTISING_KEY_LEN] = plain.as_slice().try_into().map_err(|_| {
                tracing::error!(path = %path.display(), "advertising key is not 32 bytes");
                Error::AdvertisingUnusable(path.display().to_string())
            })?;
            return Ok(Self(key));
        }

        let mut key = [0u8; ADVERTISING_KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| Error::KeyGeneration)?;
        let sealed = store.seal(&key)?;
        fs::create_dir_all(data_dir)?;
        write_atomically(&path, &sealed)?;
        tracing::info!("created the advertising key");
        Ok(Self(key))
    }

    /// Stores `key` as this device's advertising key (plan 02).
    ///
    /// The privileged installer copies the Mac's key into a fresh helper
    /// identity so both advertisements resolve to the same Mac. Idempotent for
    /// the same key; refuses to replace a different one, because that would
    /// silently make the Mac look like two devices to every viewer that trusted
    /// it.
    ///
    /// # Errors
    ///
    /// [`Error::AdvertisingUnusable`] when a different key is already stored or
    /// the file cannot be sealed or written.
    pub fn import(
        store: &dyn KeyStore,
        data_dir: &Path,
        key: [u8; ADVERTISING_KEY_LEN],
    ) -> Result<Self, Error> {
        let path = data_dir.join(ADVERTISING_FILE);
        if path.exists() {
            let existing = Self::load_or_create(store, data_dir)?;
            if existing.0 != key {
                tracing::error!(
                    path = %path.display(),
                    "refusing to replace a different advertising key"
                );
                return Err(Error::AdvertisingUnusable(path.display().to_string()));
            }
            return Ok(existing);
        }
        let sealed = store.seal(&key)?;
        fs::create_dir_all(data_dir)?;
        write_atomically(&path, &sealed)?;
        tracing::info!("imported the advertising key");
        Ok(Self(key))
    }

    /// The raw 32 bytes. Secret: only the trusted-device channel may carry it.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; ADVERTISING_KEY_LEN] {
        &self.0
    }

    /// Rebuilds a key from raw bytes (a key stored beside a trusted device).
    #[must_use]
    pub fn from_bytes(bytes: [u8; ADVERTISING_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// This key's resolvable id on `day`.
    #[must_use]
    pub fn rid_on(&self, day: u64) -> [u8; RID_LEN] {
        rid_for_key(&self.0, day)
    }

    /// This key's 4-character code on `day`.
    #[must_use]
    pub fn label_on(&self, day: u64) -> String {
        label_for_rid(&self.rid_on(day))
    }

    /// The current UTC day number.
    #[must_use]
    pub fn day(&self, now: SystemTime) -> u64 {
        utc_day(now)
    }

    /// The current UTC day's rid and label.
    #[must_use]
    pub fn today(&self, now: SystemTime) -> Rid {
        Rid::new(utc_day(now), self.rid_on(utc_day(now)))
    }

    /// Today's and yesterday's values, for resolving a scan just after midnight.
    ///
    /// The order is `[today, yesterday]`; [`rid_matches`] accepts either.
    #[must_use]
    pub fn expected_rids(&self, now: SystemTime) -> [Rid; 2] {
        let day = utc_day(now);
        [
            Rid::new(day, self.rid_on(day)),
            Rid::new(day.saturating_sub(1), self.rid_on(day.saturating_sub(1))),
        ]
    }
}

/// One day's resolvable id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rid {
    /// Days since 1970-01-01 UTC.
    pub day: u64,
    /// The eight public bytes an advertisement carries.
    pub bytes: [u8; RID_LEN],
}

impl Rid {
    /// Pairs a day with its bytes.
    #[must_use]
    pub const fn new(day: u64, bytes: [u8; RID_LEN]) -> Self {
        Self { day, bytes }
    }

    /// The 4-character code shown in the neutral label.
    #[must_use]
    pub fn label(&self) -> String {
        label_for_rid(&self.bytes)
    }

    /// Lowercase hex, the TXT `rid` value.
    #[must_use]
    pub fn hex(&self) -> String {
        rid_hex(&self.bytes)
    }
}

/// Whole UTC days since 1970-01-01. Before the epoch reads as day 0.
#[must_use]
pub fn utc_day(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / DAY_SECS)
}

/// `rid = first 8 bytes of HMAC-SHA256(key, day)`.
#[must_use]
pub fn rid_for_key(key: &[u8; ADVERTISING_KEY_LEN], day: u64) -> [u8; RID_LEN] {
    let tag = tag_for_key(key, day);
    let mut rid = [0u8; RID_LEN];
    rid.copy_from_slice(&tag[..RID_LEN]);
    rid
}

fn tag_for_key(key: &[u8; ADVERTISING_KEY_LEN], day: u64) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&key, &day.to_be_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// The 4-character code for a rid: base32 of its first 20 bits.
///
/// A stranger holding the public rid derives the same code, which is why the
/// label can be the service instance name without a second TXT key.
#[must_use]
pub fn label_for_rid(rid: &[u8; RID_LEN]) -> String {
    // The first 20 bits: rid[0], rid[1] and the high nibble of rid[2].
    let bits = (u32::from(rid[0]) << 12) | (u32::from(rid[1]) << 4) | (u32::from(rid[2]) >> 4);
    let mut code = String::with_capacity(LABEL_LEN);
    for shift in [15u32, 10, 5, 0] {
        let index = usize::try_from((bits >> shift) & 0x1f).unwrap_or(0);
        code.push(char::from(ALPHABET[index]));
    }
    code
}

/// "`Mac · 7F2K`": the platform word plus the rotating code. Never a name.
#[must_use]
pub fn neutral_label(platform_word: &str, rid: &[u8; RID_LEN]) -> String {
    format!("{platform_word} \u{b7} {}", label_for_rid(rid))
}

/// Lowercase hex for the TXT `rid` key.
#[must_use]
pub fn rid_hex(rid: &[u8; RID_LEN]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(RID_LEN * 2);
    for byte in rid {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Parses a TXT `rid` (16 lowercase or uppercase hex characters).
#[must_use]
pub fn rid_from_hex(text: &str) -> Option<[u8; RID_LEN]> {
    if text.len() != RID_LEN * 2 || !text.is_ascii() {
        return None;
    }
    let mut rid = [0u8; RID_LEN];
    for (index, byte) in rid.iter_mut().enumerate() {
        let start = index * 2;
        *byte = u8::from_str_radix(text.get(start..start + 2)?, 16).ok()?;
    }
    Some(rid)
}

/// Whether `rid` is `key`'s value for today or yesterday.
#[must_use]
pub fn rid_matches(key: &[u8; ADVERTISING_KEY_LEN], rid: &[u8], now: SystemTime) -> bool {
    let day = utc_day(now);
    let candidates = [
        rid_for_key(key, day),
        rid_for_key(key, day.saturating_sub(1)),
    ];
    candidates
        .iter()
        .any(|candidate| candidate.as_slice() == rid)
}

/// The trusted device whose advertising key produced `rid`, if any.
///
/// Today's and yesterday's values are both accepted, so a viewer that scanned
/// a moment before midnight still recognises the device after it.
#[must_use]
pub fn resolve<'a>(
    devices: &'a [TrustedDevice],
    rid: &[u8],
    now: SystemTime,
) -> Option<&'a TrustedDevice> {
    devices.iter().find(|device| {
        device
            .adv_key
            .is_some_and(|key| rid_matches(&key, rid, now))
    })
}

/// Length of the Bluetooth beacon that says which device is near (task 29,
/// section 3.6): a service UUID, the one thing every platform can broadcast.
pub const BEACON_LEN: usize = 16;
/// How long one beacon lasts, in seconds.
pub const BEACON_SECS: u64 = 900;
/// The first half of every beacon, so a scan can tell ours from the rest.
const BEACON_PREFIX: [u8; 8] = [0x6f, 0x79, 0x6e, 0x61, 0xd7, 0x0b, 0x4e, 0xa2];
/// Keeps the beacon apart from the `rid`, which uses the same key.
const BEACON_LABEL: &[u8] = b"oyna drop beacon";

/// What a device broadcasts over Bluetooth during `now`'s quarter of an hour.
///
/// Only a device that holds `key` can tell whose it is. It is a hint about
/// distance and proves nothing: anyone can repeat it.
#[must_use]
pub fn beacon_for_key(key: &[u8; ADVERTISING_KEY_LEN], now: SystemTime) -> [u8; BEACON_LEN] {
    beacon_in(key, beacon_slot(now))
}

/// Whether these bytes look like a beacon at all. Cheap, for the many that don't.
#[must_use]
pub fn is_beacon(uuid: &[u8]) -> bool {
    uuid.len() == BEACON_LEN && uuid.starts_with(&BEACON_PREFIX)
}

/// Seconds until [`beacon_for_key`] changes.
#[must_use]
pub fn beacon_time_left(now: SystemTime) -> u64 {
    BEACON_SECS - now.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs()) % BEACON_SECS
}

/// Whether `beacon` is `key`'s, now or a quarter of an hour either way: two
/// clocks rarely agree.
#[must_use]
pub fn beacon_matches(key: &[u8; ADVERTISING_KEY_LEN], beacon: &[u8], now: SystemTime) -> bool {
    let slot = beacon_slot(now);
    is_beacon(beacon)
        && [slot.saturating_sub(1), slot, slot.saturating_add(1)]
            .iter()
            .any(|slot| beacon_in(key, *slot) == beacon)
}

fn beacon_slot(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / BEACON_SECS)
}

fn beacon_in(key: &[u8; ADVERTISING_KEY_LEN], slot: u64) -> [u8; BEACON_LEN] {
    let mut message = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    message.update(BEACON_LABEL);
    message.update(&slot.to_be_bytes());
    let mut beacon = [0u8; BEACON_LEN];
    let (prefix, id) = beacon.split_at_mut(BEACON_PREFIX.len());
    prefix.copy_from_slice(&BEACON_PREFIX);
    id.copy_from_slice(&message.sign().as_ref()[..id.len()]);
    beacon
}

/// The Bonjour service of a device that takes Drops (task 29).
///
/// It is not `_oyna._tcp`: an older app would list a phone there as a screen it
/// can open. Seeing this service also says the device is new enough.
pub const DROP_SERVICE: &str = "_oyna-drop._tcp";

/// The Drop version in the advertisement.
const DROP_ADVERT_VERSION: &str = "1";

/// What a device that takes Drops says about itself on the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropAdvert {
    /// Today's rotating id. Only devices that hold the key can resolve it.
    pub rid: [u8; RID_LEN],
    /// The device's name, **only** while it is open to everyone nearby.
    pub open_name: Option<String>,
}

impl DropAdvert {
    /// The instance name: the device's own while it is open, neutral otherwise.
    #[must_use]
    pub fn label(&self, platform_word: &str) -> String {
        self.open_name
            .clone()
            .unwrap_or_else(|| neutral_label(platform_word, &self.rid))
    }

    /// The TXT record.
    #[must_use]
    pub fn txt(&self) -> Vec<(&'static str, String)> {
        let mut txt = vec![
            ("rid", rid_hex(&self.rid)),
            ("ver", DROP_ADVERT_VERSION.to_owned()),
        ];
        if let Some(name) = &self.open_name {
            txt.push(("open", "1".to_owned()));
            txt.push(("name", name.clone()));
        }
        txt
    }

    /// Reads a TXT record that anyone on the network may have written. `None`
    /// without a usable id and version; an unusable name counts as not open.
    pub fn from_txt<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let rid = rid_from_hex(get("rid")?)?;
        get("ver")?.parse::<u8>().ok().filter(|ver| *ver > 0)?;
        let open_name = get("name")
            .filter(|_| get("open") == Some("1"))
            .filter(|name| crate::pairing::validate_name(name).is_ok())
            .map(str::to_owned);
        Some(Self { rid, open_name })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_beacon_is_known_only_with_its_key_and_only_for_a_while() {
        let (mine, other) = ([7u8; 32], [8u8; 32]);
        let now = UNIX_EPOCH + std::time::Duration::from_hours(500_000);
        let after = |secs| now + std::time::Duration::from_secs(secs);
        let beacon = beacon_for_key(&mine, now);
        assert!(beacon_matches(&mine, &beacon, now));
        assert!(!beacon_matches(&other, &beacon, now));
        // A clock that is a little off still knows it; an old copy is nobody.
        assert!(beacon_matches(&mine, &beacon, after(BEACON_SECS)));
        assert!(!beacon_matches(&mine, &beacon, after(3 * BEACON_SECS)));
        // The next one shares nothing but the prefix, nor does today's rid.
        let left = beacon_time_left(now);
        assert!((1..=BEACON_SECS).contains(&left));
        assert_eq!(beacon_for_key(&mine, after(left - 1)), beacon);
        assert_ne!(beacon_for_key(&mine, after(left)), beacon);
        assert_ne!(beacon[8..], rid_for_key(&mine, utc_day(now)));
        // Rubbish from the air.
        for bad in [&beacon[..8], &beacon[..15], &[][..], &[0u8; 16][..]] {
            assert!(!beacon_matches(&mine, bad, now));
        }
    }
    use crate::testing::MemoryKeyStore;
    use std::time::Duration;

    fn at(day: u64, hour: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_hours(day * 24 + hour)
    }

    fn key() -> AdvertisingKey {
        AdvertisingKey::from_bytes([0x42; ADVERTISING_KEY_LEN])
    }

    #[test]
    fn the_key_is_created_once_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        let first = AdvertisingKey::load_or_create(&store, dir.path()).unwrap();
        let before = fs::read(dir.path().join(ADVERTISING_FILE)).unwrap();
        let second = AdvertisingKey::load_or_create(&store, dir.path()).unwrap();
        assert_eq!(first.as_bytes(), second.as_bytes());
        assert_eq!(before, fs::read(dir.path().join(ADVERTISING_FILE)).unwrap());
        assert_eq!(first.as_bytes().len(), ADVERTISING_KEY_LEN);
    }

    #[test]
    fn an_unusable_file_is_an_error_and_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        AdvertisingKey::load_or_create(&store, dir.path()).unwrap();
        let path = dir.path().join(ADVERTISING_FILE);
        let mut sealed = fs::read(&path).unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        fs::write(&path, &sealed).unwrap();
        let error = AdvertisingKey::load_or_create(&store, dir.path()).unwrap_err();
        assert!(matches!(error, Error::AdvertisingUnusable(_)));
        assert_eq!(sealed, fs::read(&path).unwrap());
    }

    #[test]
    fn a_key_sealed_by_another_store_is_unusable() {
        let dir = tempfile::tempdir().unwrap();
        AdvertisingKey::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap();
        let error = AdvertisingKey::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap_err();
        assert!(matches!(error, Error::AdvertisingUnusable(_)));
    }

    /// Plan 02: the privileged installer copies the Mac's key into the helper.
    #[test]
    fn import_is_idempotent_and_refuses_a_different_key() {
        let source = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        let original = AdvertisingKey::load_or_create(&store, source.path()).unwrap();

        let helper = tempfile::tempdir().unwrap();
        AdvertisingKey::import(&store, helper.path(), *original.as_bytes()).unwrap();
        let loaded = AdvertisingKey::load_or_create(&store, helper.path()).unwrap();
        assert_eq!(loaded.as_bytes(), original.as_bytes());

        // The same key again is fine; a different one must not replace it.
        AdvertisingKey::import(&store, helper.path(), *original.as_bytes()).unwrap();
        let mut different = *original.as_bytes();
        different[0] ^= 0xff;
        assert!(AdvertisingKey::import(&store, helper.path(), different).is_err());
        assert_eq!(
            AdvertisingKey::load_or_create(&store, helper.path())
                .unwrap()
                .as_bytes(),
            original.as_bytes(),
            "the stored key is untouched"
        );
    }

    #[test]
    fn the_rid_rotates_at_the_utc_day_boundary() {
        let key = key();
        let day_start = UNIX_EPOCH + Duration::from_hours(20_000 * 24);
        let last_second = day_start + Duration::from_secs(86_399);
        let midnight = day_start + Duration::from_hours(24);
        assert_eq!(utc_day(last_second), 20_000);
        assert_eq!(utc_day(midnight), 20_001);
        assert_ne!(key.rid_on(20_000), key.rid_on(20_001));
        assert_ne!(key.label_on(20_000), key.label_on(20_001));
    }

    #[test]
    fn the_rid_is_the_first_eight_bytes_of_hmac_sha256_of_the_day() {
        let key = key();
        let tag = tag_for_key(&key.0, 19_000);
        assert_eq!(key.rid_on(19_000), tag[..RID_LEN]);
    }

    #[test]
    fn yesterday_resolves_just_after_midnight() {
        let key = key();
        let yesterday = at(20_000, 23);
        let today = at(20_001, 0);
        let old = key.today(yesterday);
        let expected = key.expected_rids(today);
        assert_eq!(expected[1], old);
        assert!(rid_matches(key.as_bytes(), &old.bytes, today));
        assert_ne!(expected[0], expected[1]);
    }

    #[test]
    fn the_label_is_base32_of_the_first_twenty_bits_of_the_rid() {
        let rid = [0b1010_1010, 0b1100_0011, 0b1111_0000, 0, 0, 0, 0, 0];
        let code = label_for_rid(&rid);
        assert_eq!(code.len(), LABEL_LEN);
        // 10101 01011 00001 11111 -> N B 1 Z
        assert_eq!(code, "NB1Z");
        assert_eq!(neutral_label("Mac", &rid), "Mac \u{b7} NB1Z");
    }

    #[test]
    fn the_hex_form_round_trips() {
        let rid = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x7f];
        assert_eq!(rid_hex(&rid), "001122334455667f");
        assert_eq!(rid_from_hex("001122334455667F"), Some(rid));
        assert_eq!(rid_from_hex("0011"), None);
        assert_eq!(rid_from_hex("00112233445566zz"), None);
    }

    /// A stranger sees only today's rid and the label derived from it: no key
    /// bytes, and consecutive days share nothing a watcher can link.
    #[test]
    fn public_values_reveal_no_key_material_and_do_not_repeat() {
        let key = key();
        let mut rids = std::collections::BTreeSet::new();
        let mut labels = std::collections::BTreeSet::new();
        for day in 20_000..20_064 {
            let rid = key.rid_on(day);
            let public = format!(
                "rid={} label={} role=host state=ready ver=1",
                rid_hex(&rid),
                label_for_rid(&rid)
            );
            assert!(
                !public.contains(&String::from_utf8_lossy(&key.0).to_string()),
                "no key text in the advertisement"
            );
            // The 32-byte key must not appear as a byte run either.
            assert!(
                !public
                    .as_bytes()
                    .windows(ADVERTISING_KEY_LEN)
                    .any(|window| window == key.as_bytes()),
                "no key bytes in the advertisement"
            );
            assert!(rids.insert(rid), "a rid must not repeat");
            labels.insert(label_for_rid(&rid));
        }
        // Labels are 20 bits, so 64 days repeat rarely but may collide; the
        // rids themselves are the identity and must all differ.
        assert_eq!(rids.len(), 64);
        assert!(labels.len() >= 60, "labels should mostly differ too");
    }

    #[test]
    fn resolve_finds_the_device_behind_todays_or_yesterdays_rid() {
        let key = key();
        let device = TrustedDevice {
            public_key: [7u8; crate::identity::PUBLIC_KEY_LEN],
            name: "Mac mini".to_owned(),
            platform: crate::trust::Platform::MacOs,
            kind: crate::trust::DeviceKind::Personal,
            permissions: crate::trust::Permissions::ALL_PERSONAL,
            added_at: 0,
            introduced_by: None,
            wake: None,
            adv_key: Some(*key.as_bytes()),
            ask_each_time: false,
            last_seen: 0,
            nickname: None,
            feature_switches: crate::features::FeatureSwitches::default_for(
                crate::trust::DeviceKind::Personal,
            ),
        };
        let now = at(20_001, 0);
        let devices = [device.clone()];
        let today = key.today(now);
        let yesterday = key.expected_rids(now)[1];
        assert_eq!(resolve(&devices, &today.bytes, now), Some(&device));
        assert_eq!(resolve(&devices, &yesterday.bytes, now), Some(&device));
        assert_eq!(resolve(&devices, &[0u8; RID_LEN], now), None);
    }

    #[test]
    fn two_installations_do_not_share_a_rid() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = AdvertisingKey::load_or_create(&MemoryKeyStore::new(), dir_a.path()).unwrap();
        let b = AdvertisingKey::load_or_create(&MemoryKeyStore::new(), dir_b.path()).unwrap();
        assert_ne!(a.as_bytes(), b.as_bytes());
        assert_ne!(a.rid_on(20_000), b.rid_on(20_000));
    }

    #[test]
    fn a_drop_advert_names_the_device_only_while_it_is_open() {
        let read = |txt: &[(&str, String)]| {
            DropAdvert::from_txt(|key| {
                txt.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.as_str())
            })
        };
        let closed = DropAdvert {
            rid: [0x5a; RID_LEN],
            open_name: None,
        };
        assert!(
            closed
                .txt()
                .iter()
                .all(|(key, _)| ["rid", "ver"].contains(key))
        );
        assert_eq!(closed.label("Phone"), neutral_label("Phone", &closed.rid));
        assert_eq!(read(&closed.txt()).as_ref(), Some(&closed));

        let open = DropAdvert {
            open_name: Some("Aziz’s iPhone".to_owned()),
            ..closed.clone()
        };
        assert_eq!(open.label("Phone"), "Aziz’s iPhone");
        assert_eq!(read(&open.txt()).as_ref(), Some(&open));

        // A name without `open`, or one that is not a name, is not an opening.
        let mut txt = open.txt();
        txt.retain(|(key, _)| *key != "open");
        assert_eq!(read(&txt).as_ref(), Some(&closed));
        let mut txt = open.txt();
        txt[3].1 = "x".repeat(65);
        assert_eq!(read(&txt).as_ref(), Some(&closed));
        assert_eq!(
            read(&[("rid", "zz".to_owned()), ("ver", "1".to_owned())]),
            None
        );
        assert_eq!(read(&closed.txt()[..1]), None);
    }
}
