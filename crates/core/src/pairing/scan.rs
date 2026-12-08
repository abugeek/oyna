//! Scan to pair: camera scan replaces code comparison (Phase 2 track B, N8).
//!
//! See `docs/design/scan-to-pair.md`.
//!
//! The QR code carries a 256-bit secret, an offer id, a key tag, and LAN
//! addresses in its fragment. Rust generates the payload and QR matrix; native
//! platforms display the QR matrix and point their cameras to scan it.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::PairingError;
use super::gate::{GateError, OfferGate};
use crate::identity::PUBLIC_KEY_LEN;

/// Payload version in the QR URL fragment.
pub const SCAN_PAYLOAD_VERSION: u8 = 1;
/// Default URI scheme when no HTTPS website domain is provided.
pub const SCAN_DEFAULT_SCHEME: &str = "oyna://p#";
/// Length of the scan offer identifier, in bytes.
pub const OFFER_ID_LEN: usize = 8;
/// Length of the scan one-time secret, in bytes.
pub const SECRET_LEN: usize = 32;
/// Length of the key tag, in bytes.
pub const KEY_TAG_LEN: usize = 16;
/// Length of the scan proof MAC, in bytes.
pub const SCAN_PROOF_LEN: usize = 32;
/// Maximum number of addresses carried in the QR payload.
pub const MAX_ADDRESSES: usize = 4;
/// How often the secret and offer id rotate while the QR is displayed.
pub const ROTATION_INTERVAL: Duration = Duration::from_secs(30);
/// Grace period during which the previous rotated secret remains accepted.
pub const ROTATION_GRACE: Duration = Duration::from_secs(5);

const KEY_TAG_INFO: &[u8] = b"oyna-scan-key-v1";
const SCAN_PROOF_INFO: &[u8] = b"oyna-scan-proof-v1";

/// A 32-byte one-time secret that zeroizes its memory on drop.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct ScanSecret(pub [u8; SECRET_LEN]);

impl std::fmt::Debug for ScanSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED ScanSecret]")
    }
}

/// The parsed contents of a scan-to-pair QR code.
#[derive(Clone, PartialEq, Eq)]
pub struct ScanPayload {
    pub version: u8,
    pub offer_id: [u8; OFFER_ID_LEN],
    pub secret: ScanSecret,
    pub key_tag: [u8; KEY_TAG_LEN],
    pub addresses: Vec<String>,
}

impl std::fmt::Debug for ScanPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanPayload")
            .field("version", &self.version)
            .field("offer_id", &self.offer_id)
            .field("secret", &"[REDACTED]")
            .field("key_tag", &"[REDACTED]")
            .field("addresses", &self.addresses)
            .finish()
    }
}

impl ScanPayload {
    /// Encodes the payload as a URL string with fragment parameters.
    ///
    /// If `base_url` is provided (e.g. `"https://oyna.abugeek.dev"`), it is
    /// formatted as `{base_url}/p#{params}`. Otherwise it uses `oyna://p#{params}`.
    #[must_use]
    pub fn encode(&self, base_url: Option<&str>) -> String {
        let o_b64 = URL_SAFE_NO_PAD.encode(self.offer_id);
        let s_b64 = URL_SAFE_NO_PAD.encode(&self.secret.0);
        let k_b64 = URL_SAFE_NO_PAD.encode(self.key_tag);
        let a_str = self.addresses.join(",");

        let fragment = format!(
            "v={}&o={}&s={}&k={}&a={}",
            self.version, o_b64, s_b64, k_b64, a_str
        );

        match base_url {
            Some(base) => {
                let trimmed = base.trim_end_matches('/');
                format!("{trimmed}/p#{fragment}")
            }
            None => format!("{SCAN_DEFAULT_SCHEME}{fragment}"),
        }
    }

    /// The QR matrix a shell draws for this offer.
    ///
    /// One implementation for every platform: the WinUI sheet and the Mac sheet
    /// draw the same modules, so a phone that reads one reads the other.
    ///
    /// # Errors
    ///
    /// [`PairingError::Malformed`] when the URI is too long for a QR code, which
    /// needs an address list far longer than [`MAX_ADDRESSES`] allows.
    pub fn qr(&self, base_url: Option<&str>) -> Result<QrMatrix, PairingError> {
        QrMatrix::generate(&self.encode(base_url))
    }

    /// Parses a QR payload from a full URL or fragment string.
    pub fn parse(raw: &str) -> Result<Self, PairingError> {
        let fragment = if let Some((_, frag)) = raw.split_once('#') {
            frag
        } else {
            raw
        };

        let mut version = None;
        let mut offer_id = None;
        let mut secret = None;
        let mut key_tag = None;
        let mut addresses = Vec::new();

        for part in fragment.split('&') {
            if part.is_empty() {
                continue;
            }
            let (key, val) = part
                .split_once('=')
                .ok_or(PairingError::Malformed("parameter without '='"))?;

            match key {
                "v" => {
                    let v: u8 = val
                        .parse()
                        .map_err(|_| PairingError::Malformed("payload version"))?;
                    if v != SCAN_PAYLOAD_VERSION {
                        return Err(PairingError::Malformed("unsupported payload version"));
                    }
                    version = Some(v);
                }
                "o" => {
                    let bytes = URL_SAFE_NO_PAD
                        .decode(val)
                        .map_err(|_| PairingError::Malformed("offer id base64"))?;
                    if bytes.len() != OFFER_ID_LEN {
                        return Err(PairingError::Malformed("offer id length"));
                    }
                    let mut arr = [0u8; OFFER_ID_LEN];
                    arr.copy_from_slice(&bytes);
                    offer_id = Some(arr);
                }
                "s" => {
                    let bytes = URL_SAFE_NO_PAD
                        .decode(val)
                        .map_err(|_| PairingError::Malformed("secret base64"))?;
                    if bytes.len() != SECRET_LEN {
                        return Err(PairingError::Malformed("secret length"));
                    }
                    let mut arr = [0u8; SECRET_LEN];
                    arr.copy_from_slice(&bytes);
                    secret = Some(ScanSecret(arr));
                }
                "k" => {
                    let bytes = URL_SAFE_NO_PAD
                        .decode(val)
                        .map_err(|_| PairingError::Malformed("key tag base64"))?;
                    if bytes.len() != KEY_TAG_LEN {
                        return Err(PairingError::Malformed("key tag length"));
                    }
                    let mut arr = [0u8; KEY_TAG_LEN];
                    arr.copy_from_slice(&bytes);
                    key_tag = Some(arr);
                }
                "a" => {
                    for addr in val.split(',') {
                        let trimmed = addr.trim();
                        if !trimmed.is_empty() {
                            if addresses.len() >= MAX_ADDRESSES {
                                return Err(PairingError::Malformed("too many addresses in QR"));
                            }
                            addresses.push(trimmed.to_owned());
                        }
                    }
                }
                _ => {
                    // Unknown fragment parameters are ignored for forward compatibility.
                }
            }
        }

        let version = version.ok_or(PairingError::Malformed("missing 'v'"))?;
        let offer_id = offer_id.ok_or(PairingError::Malformed("missing 'o'"))?;
        let secret = secret.ok_or(PairingError::Malformed("missing 's'"))?;
        let key_tag = key_tag.ok_or(PairingError::Malformed("missing 'k'"))?;

        if addresses.is_empty() {
            return Err(PairingError::Malformed("missing 'a' addresses"));
        }

        Ok(Self {
            version,
            offer_id,
            secret,
            key_tag,
            addresses,
        })
    }
}

/// Computes the 16-byte key tag:
/// `HMAC-SHA256(s, "oyna-scan-key-v1" || host_identity_public_key)[..16]`.
#[must_use]
pub fn compute_key_tag(
    secret: &[u8; SECRET_LEN],
    host_public_key: &[u8; PUBLIC_KEY_LEN],
) -> [u8; KEY_TAG_LEN] {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret);
    let mut ctx = ring::hmac::Context::with_key(&key);
    ctx.update(KEY_TAG_INFO);
    ctx.update(host_public_key);
    let tag = ctx.sign();

    let mut out = [0u8; KEY_TAG_LEN];
    out.copy_from_slice(&tag.as_ref()[..KEY_TAG_LEN]);
    out
}

/// Verifies `key_tag` in constant time.
#[must_use]
pub fn verify_key_tag(
    secret: &[u8; SECRET_LEN],
    host_public_key: &[u8; PUBLIC_KEY_LEN],
    expected: &[u8; KEY_TAG_LEN],
) -> bool {
    let actual = compute_key_tag(secret, host_public_key);
    crate::pairing::derive::equal(&actual, expected)
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// Computes the 32-byte scan proof MAC:
/// ```text
/// scan_key = HKDF-SHA256(salt = transcript, ikm = s, info = "oyna-scan-proof-v1")
/// mac      = HMAC-SHA256(scan_key, "oyna-scan-proof-v1" || transcript)
/// ```
pub fn compute_scan_proof(
    transcript: &[u8; 32],
    secret: &[u8; SECRET_LEN],
) -> Result<[u8; SCAN_PROOF_LEN], PairingError> {
    let prk = Salt::new(HKDF_SHA256, transcript).extract(secret);
    let mut scan_key = [0u8; 32];
    prk.expand(&[SCAN_PROOF_INFO], Len(32))
        .and_then(|okm| okm.fill(&mut scan_key))
        .map_err(|_| PairingError::Crypto)?;

    let hmac_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &scan_key);
    let mut ctx = ring::hmac::Context::with_key(&hmac_key);
    ctx.update(SCAN_PROOF_INFO);
    ctx.update(transcript);
    let tag = ctx.sign();

    let mut out = [0u8; SCAN_PROOF_LEN];
    out.copy_from_slice(tag.as_ref());
    scan_key.zeroize();
    Ok(out)
}

/// Verifies a scan proof in constant time.
#[must_use]
pub fn verify_scan_proof(
    transcript: &[u8; 32],
    secret: &[u8; SECRET_LEN],
    expected_mac: &[u8; SCAN_PROOF_LEN],
) -> bool {
    if let Ok(actual) = compute_scan_proof(transcript, secret) {
        crate::pairing::derive::equal(&actual, expected_mac)
    } else {
        false
    }
}

/// An active scan offer slot (either current or in the 5s grace period).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
struct OfferSlot {
    offer_id: [u8; OFFER_ID_LEN],
    secret: [u8; SECRET_LEN],
    key_tag: [u8; KEY_TAG_LEN],
    #[zeroize(skip)]
    created_at: Instant,
}

/// Manages scan offer creation, 30s secret rotation, 5s grace period, and rate-limiting.
pub struct ScanOfferManager {
    host_public_key: [u8; PUBLIC_KEY_LEN],
    addresses: Vec<String>,
    current: OfferSlot,
    previous: Option<OfferSlot>,
    gate: OfferGate,
    base_url: Option<String>,
}

impl std::fmt::Debug for ScanOfferManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanOfferManager")
            .field("host_public_key", &self.host_public_key)
            .field("addresses", &self.addresses)
            .field("current_offer_id", &self.current.offer_id)
            .field("has_previous", &self.previous.is_some())
            .finish_non_exhaustive()
    }
}

impl ScanOfferManager {
    /// Creates a new scan offer manager at `now`.
    pub fn new(
        now: Instant,
        host_public_key: [u8; PUBLIC_KEY_LEN],
        addresses: Vec<String>,
        base_url: Option<String>,
    ) -> Result<Self, PairingError> {
        let current = generate_slot(now, &host_public_key)?;
        Ok(Self {
            host_public_key,
            addresses,
            current,
            previous: None,
            gate: OfferGate::new(now),
            base_url,
        })
    }

    /// Returns the current active QR payload.
    #[must_use]
    pub fn current_payload(&self) -> ScanPayload {
        ScanPayload {
            version: SCAN_PAYLOAD_VERSION,
            offer_id: self.current.offer_id,
            secret: ScanSecret(self.current.secret),
            key_tag: self.current.key_tag,
            addresses: self.addresses.clone(),
        }
    }

    /// Returns the encoded QR string for the current offer.
    #[must_use]
    pub fn current_qr_text(&self) -> String {
        self.current_payload().encode(self.base_url.as_deref())
    }

    /// Checks if a rotation is due (every 30s) and rotates if needed.
    ///
    /// The previous slot remains valid for 5 seconds after rotation.
    pub fn rotate_if_due(&mut self, now: Instant) -> Result<bool, GateError> {
        self.gate.check(now)?;
        if now.duration_since(self.current.created_at) >= ROTATION_INTERVAL {
            self.rotate(now)?;
            Ok(true)
        } else {
            // Clean up previous if grace period expired
            if let Some(prev) = &self.previous
                && now.duration_since(prev.created_at) >= (ROTATION_INTERVAL + ROTATION_GRACE)
            {
                self.previous = None;
            }
            Ok(false)
        }
    }

    /// Force rotates the scan offer.
    pub fn rotate(&mut self, now: Instant) -> Result<ScanPayload, GateError> {
        self.gate.check(now)?;
        let new_slot = generate_slot(now, &self.host_public_key).map_err(|_| GateError::Expired)?;
        let old = std::mem::replace(&mut self.current, new_slot);
        self.previous = Some(old);
        Ok(self.current_payload())
    }

    /// Verifies a scan proof against the active offer slots.
    ///
    /// On success, consumes the offer so it cannot be reused and returns the
    /// matching slot's 32-byte secret.
    /// On failure, records a rejection in the offer gate.
    pub fn verify_proof(
        &mut self,
        now: Instant,
        offer_id: &[u8; OFFER_ID_LEN],
        transcript: &[u8; 32],
        mac: &[u8; SCAN_PROOF_LEN],
    ) -> Result<[u8; SECRET_LEN], PairingError> {
        if let Err(e) = self.gate.check(now) {
            return Err(match e {
                GateError::Expired | GateError::Used | GateError::LockedOut { .. } => {
                    PairingError::OfferUnavailable
                }
            });
        }

        let secret = if *offer_id == self.current.offer_id {
            Some(self.current.secret)
        } else if let Some(prev) = &self.previous {
            if *offer_id == prev.offer_id
                && now.duration_since(self.current.created_at) <= ROTATION_GRACE
            {
                Some(prev.secret)
            } else {
                None
            }
        } else {
            None
        };

        let Some(secret) = secret else {
            self.gate.record_rejection(now);
            return Err(PairingError::OfferUnavailable);
        };

        if !verify_scan_proof(transcript, &secret, mac) {
            self.gate.record_rejection(now);
            return Err(PairingError::WrongProof);
        }

        self.gate.consume();
        Ok(secret)
    }

    /// Records a rejected pairing attempt against this scan offer's gate.
    pub fn record_rejection(&mut self, now: Instant) {
        self.gate.record_rejection(now);
    }

    /// The offer gate guarding this scan manager.
    #[must_use]
    pub fn gate(&self) -> &OfferGate {
        &self.gate
    }
}

fn generate_slot(
    now: Instant,
    host_public_key: &[u8; PUBLIC_KEY_LEN],
) -> Result<OfferSlot, PairingError> {
    let rng = SystemRandom::new();
    let mut offer_id = [0u8; OFFER_ID_LEN];
    rng.fill(&mut offer_id).map_err(|_| PairingError::Crypto)?;

    let mut secret = [0u8; SECRET_LEN];
    rng.fill(&mut secret).map_err(|_| PairingError::Crypto)?;

    let key_tag = compute_key_tag(&secret, host_public_key);
    Ok(OfferSlot {
        offer_id,
        secret,
        key_tag,
        created_at: now,
    })
}

/// A rendered QR code matrix of modules for native UI platforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub width: u32,
    /// Row-major list of booleans: true for dark/black module, false for light/white module.
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Generates a QR matrix from arbitrary text.
    pub fn generate(text: &str) -> Result<Self, PairingError> {
        let code = qrcode::QrCode::new(text.as_bytes())
            .map_err(|_| PairingError::Malformed("cannot encode QR code"))?;
        let width = u32::try_from(code.width())
            .map_err(|_| PairingError::Malformed("QR width overflow"))?;
        let colors = code.to_colors();
        let modules = colors
            .into_iter()
            .map(|c| matches!(c, qrcode::Color::Dark))
            .collect();

        Ok(Self { width, modules })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trip() {
        let payload = ScanPayload {
            version: 1,
            offer_id: [1, 2, 3, 4, 5, 6, 7, 8],
            secret: ScanSecret([42u8; 32]),
            key_tag: [7u8; 16],
            addresses: vec!["192.168.1.10:5901".into(), "10.0.0.5:5901".into()],
        };

        let encoded = payload.encode(Some("https://oyna.app"));
        assert!(encoded.starts_with("https://oyna.app/p#v=1"));
        let parsed = ScanPayload::parse(&encoded).unwrap();
        assert_eq!(payload, parsed);

        let default_encoded = payload.encode(None);
        assert!(default_encoded.starts_with("oyna://p#v=1"));
        let parsed_default = ScanPayload::parse(&default_encoded).unwrap();
        assert_eq!(payload, parsed_default);
    }

    #[test]
    fn key_tag_and_proof_vectors() {
        let secret = [0x55u8; 32];
        let host_pk = [0x33u8; 32];
        let transcript = [0xaau8; 32];

        let tag = compute_key_tag(&secret, &host_pk);
        assert!(verify_key_tag(&secret, &host_pk, &tag));
        assert!(!verify_key_tag(&secret, &[0x34u8; 32], &tag));

        let proof = compute_scan_proof(&transcript, &secret).unwrap();
        assert!(verify_scan_proof(&transcript, &secret, &proof));
        assert!(!verify_scan_proof(&[0xabu8; 32], &secret, &proof));
        assert!(!verify_scan_proof(&transcript, &[0x56u8; 32], &proof));
    }

    #[test]
    fn scan_manager_rotation_and_grace_period() {
        let start = Instant::now();
        let host_pk = [0x11u8; 32];
        let mut mgr =
            ScanOfferManager::new(start, host_pk, vec!["127.0.0.1:5901".into()], None).unwrap();

        let initial_payload = mgr.current_payload();
        let transcript = [0x22u8; 32];
        let initial_proof = compute_scan_proof(&transcript, &initial_payload.secret.0).unwrap();

        // After 30 seconds, rotate
        let t_30 = start + Duration::from_secs(30);
        assert!(mgr.rotate_if_due(t_30).unwrap());
        let rotated_payload = mgr.current_payload();
        assert_ne!(initial_payload.offer_id, rotated_payload.offer_id);

        // Verify current slot returns current secret
        let mut mgr_current =
            ScanOfferManager::new(start, host_pk, vec!["127.0.0.1:5901".into()], None).unwrap();
        mgr_current.current = mgr.current.clone();
        mgr_current.previous = mgr.previous.clone();
        let rotated_proof = compute_scan_proof(&transcript, &rotated_payload.secret.0).unwrap();
        assert_eq!(
            mgr_current
                .verify_proof(t_30, &rotated_payload.offer_id, &transcript, &rotated_proof)
                .unwrap(),
            rotated_payload.secret.0
        );

        // Within 5s grace period (e.g. at 33s), the initial offer is still valid
        // and returns the previous slot's secret (NOT the rotated current secret).
        let t_33 = start + Duration::from_secs(33);
        let mut mgr_clone =
            ScanOfferManager::new(start, host_pk, vec!["127.0.0.1:5901".into()], None).unwrap();
        // Set up the same rotated state
        mgr_clone.current = mgr.current.clone();
        mgr_clone.previous = mgr.previous.clone();

        assert_eq!(
            mgr_clone
                .verify_proof(t_33, &initial_payload.offer_id, &transcript, &initial_proof)
                .unwrap(),
            initial_payload.secret.0
        );

        // But at 36s (after grace period), initial offer fails
        let t_36 = start + Duration::from_secs(36);
        assert!(
            mgr.verify_proof(t_36, &initial_payload.offer_id, &transcript, &initial_proof)
                .is_err()
        );
    }

    #[test]
    fn qr_matrix_generation() {
        let text = "oyna://p#v=1&o=AQIDBAUGBwg&s=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&k=AQEBAQEBAQEBAQEBAQEBAQ&a=127.0.0.1:5901";
        let matrix = QrMatrix::generate(text).unwrap();
        assert!(matrix.width >= 21);
        assert_eq!(matrix.modules.len(), (matrix.width * matrix.width) as usize);
    }

    /// Renders a matrix the way a shell does — one module per `scale` pixels,
    /// with a `quiet`-module light border — so the decoder sees what a camera
    /// would.
    fn render(matrix: &QrMatrix, scale: u32, quiet: u32) -> (usize, usize, Vec<u8>) {
        let side = matrix.width + quiet * 2;
        let width = usize::try_from(side * scale).unwrap();
        let mut pixels = vec![255u8; width * width];
        for y in 0..matrix.width {
            for x in 0..matrix.width {
                if !matrix.modules[usize::try_from(y * matrix.width + x).unwrap()] {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (x + quiet) * scale + dx;
                        let py = (y + quiet) * scale + dy;
                        pixels
                            [usize::try_from(py).unwrap() * width + usize::try_from(px).unwrap()] =
                            0;
                    }
                }
            }
        }
        (width, width, pixels)
    }

    #[test]
    fn a_pairing_uri_survives_the_round_trip_through_a_camera() {
        // The plan's check: encode, render, decode, and get the same URI back.
        let payload = ScanPayload {
            version: 1,
            offer_id: [9, 8, 7, 6, 5, 4, 3, 2],
            secret: ScanSecret([0x5au8; 32]),
            key_tag: [0x11u8; 16],
            addresses: vec!["192.168.1.10:5901".into()],
        };
        let uri = payload.encode(Some("https://oyna.app"));

        let matrix = QrMatrix::generate(&uri).unwrap();
        let (width, height, pixels) = render(&matrix, 4, 4);

        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
            pixels[y * width + x]
        });
        let grids = prepared.detect_grids();
        assert_eq!(grids.len(), 1, "one code on the screen");
        let (_, decoded) = grids[0].decode().unwrap();
        assert_eq!(decoded, uri, "the phone reads back what the PC drew");
        assert_eq!(ScanPayload::parse(&decoded).unwrap(), payload);
    }

    #[test]
    fn a_payload_draws_its_own_qr() {
        let payload = ScanPayload {
            version: 1,
            offer_id: [1; 8],
            secret: ScanSecret([2; 32]),
            key_tag: [3; 16],
            addresses: vec!["10.0.0.5:5901".into()],
        };
        let matrix = payload.qr(None).unwrap();
        assert_eq!(
            matrix,
            QrMatrix::generate(&payload.encode(None)).unwrap(),
            "the matrix is the URI's, so a shell cannot draw something else"
        );
    }

    #[test]
    fn a_short_uri_round_trips_too() {
        // The default scheme, which is what a host with no custom scheme sends.
        let uri = "oyna://p#v=1&o=AQIDBAUGBwg&s=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&k=AQEBAQEBAQEBAQEBAQEBAQ&a=127.0.0.1:5901";
        let matrix = QrMatrix::generate(uri).unwrap();
        let (width, height, pixels) = render(&matrix, 3, 4);
        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
            pixels[y * width + x]
        });
        let grids = prepared.detect_grids();
        assert_eq!(grids.len(), 1);
        let (_, decoded) = grids[0].decode().unwrap();
        assert_eq!(decoded, uri);
    }
}
