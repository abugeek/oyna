//! Authenticated OYN2 media datagrams.
//!
//! Paired sessions derive an AES-256-GCM key from the 32-byte pairing token
//! with HKDF-SHA256. Every datagram is sealed with a nonce made from the
//! session id and a monotonic counter, and the OYN2 header plus that counter
//! are authenticated as associated data. The receiver tracks a 128-packet
//! replay window after successful authentication.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use thiserror::Error;

use crate::packet::{HEADER_SIZE, PacketError, PacketHeader};

/// Flag set on OYN2 datagrams that carry an encrypted payload.
pub const AUTHENTICATED_FLAG: u8 = 0x10;
/// Wire overhead: 8-byte nonce counter plus a 16-byte GCM tag.
pub const AUTH_OVERHEAD: usize = 24;

const HKDF_SALT: &[u8] = b"oyna-oyn2-v1";
/// Salt for per-session keys; see [`derive_session_media_key`].
const HKDF_SESSION_SALT: &[u8] = b"oyna-oyn2-v2";
/// Length of the host's random per-session value.
pub const SESSION_NONCE_LEN: usize = 16;
const HKDF_INFO: &[u8] = b"oyn2-udp-media-aes256gcm";
/// Client-to-host datagrams use their own key so they never share the host's
/// nonce space (both directions number their counters from zero).
const HKDF_UPLINK_INFO: &[u8] = b"oyn2-udp-uplink-aes256gcm";

/// Media authentication and replay errors.
#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid OYN2 media key")]
    InvalidKey,
    #[error("OYN2 datagram is not authenticated")]
    NotAuthenticated,
    #[error("OYN2 datagram authentication failed")]
    Authentication,
    #[error("OYN2 datagram was already received")]
    Replay,
    #[error("malformed OYN2 datagram: {0}")]
    Packet(#[from] PacketError),
}

impl From<ring::error::Unspecified> for CryptoError {
    fn from(_: ring::error::Unspecified) -> Self {
        Self::Authentication
    }
}

/// A random starting value for a sender's nonce counter, below 2^63.
///
/// The key is derived from the long-lived pairing token and the session id is
/// chosen by the viewer, so two sessions can share a key and a session id. With
/// every counter starting at zero they would then reuse AES-GCM nonces. A random
/// 63-bit start makes an overlap of counter ranges negligible. The counter is
/// sent in each datagram and the replay window accepts any first value, so
/// receivers need no change.
#[must_use]
pub fn random_counter_base() -> u64 {
    let mut bytes = [0u8; 8];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        // The system RNG failing is not expected; fall back to the clock so that
        // sessions still differ, rather than silently restarting at zero.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |elapsed| elapsed.as_nanos());
        bytes = (u64::try_from(nanos).unwrap_or(u64::MAX))
            .rotate_left(20)
            .to_be_bytes();
    }
    u64::from_be_bytes(bytes) >> 1
}

/// Derives the per-session media key from a pairing token.
#[must_use]
pub fn derive_media_key(token: &[u8; 32]) -> [u8; 32] {
    derive_key(token, HKDF_INFO)
}

/// Derives the per-session client-to-host key from a pairing token.
#[must_use]
pub fn derive_uplink_key(token: &[u8; 32]) -> [u8; 32] {
    derive_key(token, HKDF_UPLINK_INFO)
}

/// Generates a fresh random per-session nonce for the host to hand to the viewer.
///
/// # Errors
///
/// Returns [`CryptoError::InvalidKey`] if the system random source fails.
pub fn new_session_nonce() -> Result<[u8; SESSION_NONCE_LEN], CryptoError> {
    let mut nonce = [0u8; SESSION_NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| CryptoError::InvalidKey)?;
    Ok(nonce)
}

/// Derives the host-to-client media key for one session.
///
/// Unlike [`derive_media_key`], the key also depends on a random value the host
/// picks per session and sends in the hello ack, inside the pinned TLS channel.
/// Two sessions never share a key, and a leaked pairing token does not unlock
/// recorded sessions, because the nonce only ever travelled under TLS 1.3's
/// ephemeral keys. See docs/design/oyn2-session-keys.md.
#[must_use]
pub fn derive_session_media_key(token: &[u8; 32], nonce: &[u8; SESSION_NONCE_LEN]) -> [u8; 32] {
    derive_with_salt(HKDF_SESSION_SALT, token, &[HKDF_INFO, nonce])
}

/// Derives the client-to-host key for one session (see [`derive_session_media_key`]).
#[must_use]
pub fn derive_session_uplink_key(token: &[u8; 32], nonce: &[u8; SESSION_NONCE_LEN]) -> [u8; 32] {
    derive_with_salt(HKDF_SESSION_SALT, token, &[HKDF_UPLINK_INFO, nonce])
}

fn derive_key(token: &[u8; 32], info: &[u8]) -> [u8; 32] {
    derive_with_salt(HKDF_SALT, token, &[info])
}

fn derive_with_salt(salt: &[u8], token: &[u8; 32], info: &[&[u8]]) -> [u8; 32] {
    let salt = Salt::new(HKDF_SHA256, salt);
    let prk = salt.extract(token);
    let mut key = [0u8; 32];
    // The only failure mode is an impossible OKM length for this fixed type.
    let _ = prk
        .expand(info, MediaKeyType)
        .and_then(|okm| okm.fill(&mut key));
    key
}

struct MediaKeyType;

impl KeyType for MediaKeyType {
    fn len(&self) -> usize {
        32
    }
}

/// AES-256-GCM seal/open for OYN2 datagrams.
#[derive(Debug)]
pub struct MediaCipher {
    key: LessSafeKey,
}

impl MediaCipher {
    /// Builds a cipher from a pairing token.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::InvalidKey`] if ring rejects the derived key.
    pub fn from_token(token: &[u8; 32]) -> Result<Self, CryptoError> {
        Self::from_key(&derive_media_key(token))
    }

    /// Builds the client-to-host cipher from a pairing token.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::InvalidKey`] if ring rejects the derived key.
    pub fn uplink_from_token(token: &[u8; 32]) -> Result<Self, CryptoError> {
        Self::from_key(&derive_uplink_key(token))
    }

    /// Builds the host-to-client cipher for one session from the pairing token and
    /// the host's session nonce.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::InvalidKey`] if ring rejects the derived key.
    pub fn from_session(
        token: &[u8; 32],
        nonce: &[u8; SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Self::from_key(&derive_session_media_key(token, nonce))
    }

    /// Builds the client-to-host cipher for one session.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::InvalidKey`] if ring rejects the derived key.
    pub fn uplink_from_session(
        token: &[u8; 32],
        nonce: &[u8; SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Self::from_key(&derive_session_uplink_key(token, nonce))
    }

    fn from_key(key: &[u8; 32]) -> Result<Self, CryptoError> {
        let key = UnboundKey::new(&AES_256_GCM, key).map_err(|_| CryptoError::InvalidKey)?;
        Ok(Self {
            key: LessSafeKey::new(key),
        })
    }

    /// Authenticates and encrypts one complete OYN2 datagram.
    ///
    /// The input datagram is `header + payload`; the result is
    /// `header + counter + ciphertext + tag`. The header gets the authenticated
    /// flag, and the header plus counter are used as AEAD associated data.
    ///
    /// # Errors
    ///
    /// Returns a packet or authentication error when the datagram is malformed.
    pub fn seal(
        &self,
        session_id: u32,
        counter: u64,
        datagram: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if datagram.len() < HEADER_SIZE {
            return Err(PacketError::TooShort(datagram.len()).into());
        }
        let header_len_bytes: [u8; 2] = datagram
            .get(6..8)
            .ok_or(PacketError::TooShort(datagram.len()))?
            .try_into()
            .map_err(|_| PacketError::TooShort(datagram.len()))?;
        let header_len = usize::from(u16::from_be_bytes(header_len_bytes));
        if header_len < HEADER_SIZE || datagram.len() < header_len {
            return Err(PacketError::InvalidHeaderLength(
                u16::try_from(header_len).unwrap_or(u16::MAX),
            )
            .into());
        }
        let mut header = datagram
            .get(..header_len)
            .ok_or(PacketError::TooShort(datagram.len()))?
            .to_vec();
        if let Some(flag) = header.get_mut(5) {
            *flag |= AUTHENTICATED_FLAG;
        }
        let counter_bytes = counter.to_be_bytes();
        let mut aad = Vec::with_capacity(header_len + 8);
        aad.extend_from_slice(&header);
        aad.extend_from_slice(&counter_bytes);
        let mut ciphertext = datagram.get(header_len..).unwrap_or_default().to_vec();
        self.key
            .seal_in_place_append_tag(
                nonce(session_id, counter),
                Aad::from(aad.as_slice()),
                &mut ciphertext,
            )
            .map_err(|_| CryptoError::Authentication)?;

        let mut output = Vec::with_capacity(header_len + 8 + ciphertext.len());
        output.extend_from_slice(&header);
        output.extend_from_slice(&counter_bytes);
        output.extend_from_slice(&ciphertext);
        Ok(output)
    }

    /// Authenticates and decrypts one OYN2 datagram.
    ///
    /// Returns the sender counter and the original `header + payload` datagram.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::NotAuthenticated`] when the flag is missing, or
    /// an authentication/packet error for malformed or tampered input.
    pub fn open(&self, session_id: u32, datagram: &[u8]) -> Result<(u64, Vec<u8>), CryptoError> {
        let (header, _) = PacketHeader::parse(datagram)?;
        if header.flags & AUTHENTICATED_FLAG == 0 {
            return Err(CryptoError::NotAuthenticated);
        }
        let header_len_bytes: [u8; 2] = datagram
            .get(6..8)
            .ok_or(PacketError::TooShort(datagram.len()))?
            .try_into()
            .map_err(|_| PacketError::TooShort(datagram.len()))?;
        let header_len = usize::from(u16::from_be_bytes(header_len_bytes));
        let payload_len = usize::from(header.payload_len);
        let counter_offset = header_len;
        let ciphertext_offset = counter_offset + 8;
        let required = ciphertext_offset
            .checked_add(payload_len)
            .and_then(|value| value.checked_add(16))
            .ok_or(CryptoError::Authentication)?;
        if datagram.len() < required {
            return Err(PacketError::Truncated {
                declared: required,
                actual: datagram.len(),
            }
            .into());
        }
        let counter_bytes: [u8; 8] = datagram
            .get(counter_offset..ciphertext_offset)
            .ok_or(CryptoError::Authentication)?
            .try_into()
            .map_err(|_| CryptoError::Authentication)?;
        let counter = u64::from_be_bytes(counter_bytes);
        let mut aad = Vec::with_capacity(header_len + 8);
        aad.extend_from_slice(
            datagram
                .get(..header_len)
                .ok_or(CryptoError::Authentication)?,
        );
        aad.extend_from_slice(
            datagram
                .get(counter_offset..ciphertext_offset)
                .ok_or(CryptoError::Authentication)?,
        );
        let mut ciphertext = datagram
            .get(ciphertext_offset..required)
            .ok_or(CryptoError::Authentication)?
            .to_vec();
        let plaintext_len = self
            .key
            .open_in_place(
                nonce(session_id, counter),
                Aad::from(aad.as_slice()),
                &mut ciphertext,
            )
            .map_err(|_| CryptoError::Authentication)?
            .len();
        ciphertext.truncate(plaintext_len);

        let mut output = Vec::with_capacity(header_len + plaintext_len);
        output.extend_from_slice(
            datagram
                .get(..header_len)
                .ok_or(CryptoError::Authentication)?,
        );
        if let Some(flag) = output.get_mut(5) {
            *flag &= !AUTHENTICATED_FLAG;
        }
        output.extend_from_slice(&ciphertext);
        Ok((counter, output))
    }
}

/// Sliding replay window for authenticated UDP counters.
#[derive(Debug, Default)]
pub struct ReplayWindow {
    highest: Option<u64>,
    bitmap: u128,
}

impl ReplayWindow {
    /// Returns true once for a fresh counter, false for a replay or one older
    /// than the 128-packet window. Call only after authentication succeeds.
    pub fn accept(&mut self, counter: u64) -> bool {
        match self.highest {
            None => {
                self.highest = Some(counter);
                self.bitmap = 1;
                true
            }
            Some(highest) if counter > highest => {
                let shift = counter - highest;
                self.bitmap = if shift >= 128 {
                    1
                } else {
                    (self.bitmap << shift) | 1
                };
                self.highest = Some(counter);
                true
            }
            Some(highest) => {
                let difference = highest - counter;
                if difference >= 128 {
                    return false;
                }
                let bit = 1u128 << difference;
                if self.bitmap & bit != 0 {
                    false
                } else {
                    self.bitmap |= bit;
                    true
                }
            }
        }
    }
}

fn nonce(session_id: u32, counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&session_id.to_be_bytes());
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(bytes)
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;
    use crate::packet::{PacketFlags, PacketType};

    fn header(payload_len: u16) -> Vec<u8> {
        let header = PacketHeader {
            packet_type: PacketType::Video,
            flags: PacketFlags::KEYFRAME,
            session_id: 7,
            sequence: 3,
            frame_id: 9,
            pts_us: 1234,
            frame_size: u32::from(payload_len),
            fragment_index: 0,
            fragment_count: 1,
            fec_group_id: 0,
            fec_index: 0,
            fec_data_count: 1,
            fec_parity_count: 0,
            payload_len,
            frame_checksum: 42,
            send_time_us: None,
            input_seq: None,
        };
        let mut bytes = [0u8; HEADER_SIZE];
        header.write_into(&mut bytes).expect("header");
        bytes.to_vec()
    }

    #[test]
    fn seal_open_round_trip_and_tamper_rejected() {
        let cipher = MediaCipher::from_token(&[7u8; 32]).expect("cipher");
        let mut packet = header(5);
        packet.extend_from_slice(b"hello");
        let sealed = cipher.seal(7, 1, &packet).expect("seal");
        assert_eq!(sealed[5] & AUTHENTICATED_FLAG, AUTHENTICATED_FLAG);
        let (counter, plain) = cipher.open(7, &sealed).expect("open");
        assert_eq!(counter, 1);
        assert_eq!(plain, packet);

        let mut tampered = sealed;
        let index = tampered.len() - 1;
        tampered[index] ^= 0x80;
        assert!(cipher.open(7, &tampered).is_err());
    }

    #[test]
    fn uplink_key_is_distinct_and_cannot_open_host_datagrams() {
        let token = [3u8; 32];
        assert_ne!(derive_media_key(&token), derive_uplink_key(&token));
        let host = MediaCipher::from_token(&token).expect("host cipher");
        let uplink = MediaCipher::uplink_from_token(&token).expect("uplink cipher");
        let mut packet = header(2);
        packet.extend_from_slice(b"hi");
        // Same session id and counter in both directions: different keys keep
        // the nonces from colliding, and neither direction opens the other.
        let down = host.seal(7, 0, &packet).expect("seal down");
        let up = uplink.seal(7, 0, &packet).expect("seal up");
        assert_ne!(down, up);
        assert!(uplink.open(7, &down).is_err());
        assert!(host.open(7, &up).is_err());
    }

    #[test]
    fn replay_window_rejects_duplicates_and_old_packets() {
        let mut window = ReplayWindow::default();
        assert!(window.accept(1));
        assert!(!window.accept(1));
        assert!(window.accept(2));
        assert!(window.accept(130));
        assert!(window.accept(129));
        assert!(!window.accept(1));
    }

    #[test]
    fn random_counter_bases_differ_and_stay_below_two_to_the_63() {
        let bases: Vec<u64> = (0..16).map(|_| random_counter_base()).collect();
        assert!(bases.iter().all(|base| *base < 1 << 63));
        let mut unique = bases.clone();
        unique.sort_unstable();
        unique.dedup();
        assert!(unique.len() > 1, "bases should not all be equal: {bases:?}");
    }

    #[test]
    fn a_large_starting_counter_round_trips_and_is_replay_checked() {
        let cipher = MediaCipher::from_token(&[5u8; 32]).expect("cipher");
        let mut packet = header(2);
        packet.extend_from_slice(b"hi");
        let start = (1u64 << 62) + 12_345;
        let sealed = cipher.seal(7, start, &packet).expect("seal");
        let (counter, opened) = cipher.open(7, &sealed).expect("open");
        assert_eq!(counter, start);
        assert_eq!(&opened[opened.len() - 2..], b"hi");
        let mut window = ReplayWindow::default();
        assert!(window.accept(counter));
        assert!(!window.accept(counter));
        assert!(window.accept(counter + 1));
    }

    #[test]
    fn same_session_id_with_different_counter_bases_uses_different_nonces() {
        let cipher = MediaCipher::from_token(&[5u8; 32]).expect("cipher");
        let mut packet = header(2);
        packet.extend_from_slice(b"hi");
        let first = cipher.seal(7, 1_000, &packet).expect("seal");
        let second = cipher.seal(7, 9_999_000, &packet).expect("seal");
        let header_len = usize::from(u16::from_be_bytes([packet[6], packet[7]]));
        // Same plaintext, session id and key: only the counter makes the
        // ciphertexts differ.
        assert_ne!(first[header_len + 8..], second[header_len + 8..]);
    }

    #[test]
    fn session_keys_depend_on_the_nonce_and_direction() {
        let token = [9u8; 32];
        let (n1, n2) = ([1u8; SESSION_NONCE_LEN], [2u8; SESSION_NONCE_LEN]);
        let base = derive_session_media_key(&token, &n1);
        assert_ne!(base, derive_session_media_key(&token, &n2));
        assert_ne!(base, derive_session_uplink_key(&token, &n1));
        assert_ne!(
            base,
            derive_media_key(&token),
            "must differ from the v1 key"
        );
        assert_eq!(base, derive_session_media_key(&token, &n1));
    }

    #[test]
    fn session_ciphers_interoperate_only_with_the_same_nonce() {
        let token = [9u8; 32];
        let nonce = [3u8; SESSION_NONCE_LEN];
        let sender = MediaCipher::from_session(&token, &nonce).expect("sender");
        let receiver = MediaCipher::from_session(&token, &nonce).expect("receiver");
        let other = MediaCipher::from_session(&token, &[4u8; SESSION_NONCE_LEN]).expect("other");
        let mut packet = header(2);
        packet.extend_from_slice(b"hi");
        let sealed = sender.seal(7, 5, &packet).expect("seal");
        assert!(receiver.open(7, &sealed).is_ok());
        assert!(other.open(7, &sealed).is_err());
        let legacy = MediaCipher::from_token(&token).expect("legacy");
        assert!(legacy.open(7, &sealed).is_err());
    }

    #[test]
    fn fresh_session_nonces_differ() {
        let a = new_session_nonce().expect("nonce");
        let b = new_session_nonce().expect("nonce");
        assert_ne!(a, b);
    }
}
