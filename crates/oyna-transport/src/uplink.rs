//! Authenticated client-to-host OYN2 control datagrams.
//!
//! NACKs used to ride the TLS control connection. On a 2.4 GHz phone whose
//! radio is periodically away for Bluetooth, a NACK queued behind a stalled
//! TCP segment waits for TCP's own retransmission timer, so every repair paid
//! a head-of-line delay. Sending the NACK as a datagram on the media path
//! avoids that: a lost NACK is simply sent again by the receiver's policy.
//!
//! Uplink datagrams are always sealed. They use a key derived with a separate
//! HKDF label, so the client's counter never reuses a nonce of the host's
//! media stream, and the host keeps its own replay window. A datagram that
//! fails authentication, names another session, or replays a counter is
//! dropped before it can reach the retransmit cache. Each accepted NACK can
//! only replay frames already in the bounded cache, and the opener caps how
//! many NACKs it accepts per second, so the path cannot become an amplifier.
//!
//! Hosts advertise support in the hello acknowledgement (see
//! [`HELLO_ACK_UPLINK_OFFSET`]); clients keep sending NACKs over TCP to hosts
//! that do not.

use std::time::{Duration, Instant};

use thiserror::Error;

use crate::control::{ControlError, decode_nack, encode_nack};
use crate::crypto::{CryptoError, MediaCipher, ReplayWindow};
use crate::nack::NackRequest;
use crate::packet::{PacketError, PacketHeader, PacketType};

/// Byte offset of the uplink capability flags in the hello acknowledgement.
///
/// Older acknowledgements are 24 bytes long and every client parser accepts
/// trailing bytes, so the flag is invisible to clients that predate it.
pub const HELLO_ACK_UPLINK_OFFSET: usize = 24;

/// Hello-ack flag: the host accepts sealed NACK datagrams on its UDP sender
/// port.
pub const UPLINK_NACK: u8 = 0x01;

/// Hello-ack flag: the host sealed this session's media with a per-session key
/// derived from the pairing token and the nonce appended to the ack. Only set when
/// the client asked for it with [`HELLO_SESSION_KEYS`].
pub const SESSION_KEYS: u8 = 0x02;

/// Hello flag (in the otherwise reserved bits of the flags byte): the client can
/// use per-session keys.
pub const HELLO_SESSION_KEYS: u8 = 0x04;

/// Accepted uplink NACKs per [`RATE_WINDOW`]. A healthy receiver queues at
/// most 64 NACKs per 5 ms poll and usually a handful per second; this bound
/// only matters for a misbehaving peer.
const MAX_NACKS_PER_WINDOW: u32 = 512;
const RATE_WINDOW: Duration = Duration::from_secs(1);

/// Uplink datagram errors.
#[derive(Debug, Error)]
pub enum UplinkError {
    #[error("uplink authentication failed: {0}")]
    Crypto(#[from] CryptoError),
    #[error("malformed uplink datagram: {0}")]
    Packet(#[from] PacketError),
    #[error("malformed uplink NACK: {0}")]
    Control(#[from] ControlError),
    #[error("uplink datagram was already received")]
    Replay,
    #[error("uplink datagram belongs to session {0}")]
    WrongSession(u32),
    #[error("unexpected uplink packet type {0:?}")]
    UnexpectedType(PacketType),
    #[error("uplink NACK rate limit exceeded")]
    RateLimited,
}

/// Client side: seals NACK requests for the host.
#[derive(Debug)]
pub struct UplinkSealer {
    cipher: MediaCipher,
    session_id: u32,
    counter: u64,
    /// Random start of the nonce counter; see [`crate::crypto::random_counter_base`].
    nonce_base: u64,
}

impl UplinkSealer {
    /// Creates a sealer for one media session.
    ///
    /// # Errors
    ///
    /// Returns an error when the derived uplink key is invalid.
    pub fn from_token(session_id: u32, token: &[u8; 32]) -> Result<Self, CryptoError> {
        Ok(Self {
            cipher: MediaCipher::uplink_from_token(token)?,
            session_id,
            counter: 0,
            nonce_base: crate::crypto::random_counter_base(),
        })
    }

    /// Creates a sealer keyed for one session from the pairing token and the
    /// host's session nonce.
    ///
    /// # Errors
    ///
    /// Returns an error when the derived uplink key is invalid.
    pub fn from_session(
        session_id: u32,
        token: &[u8; 32],
        nonce: &[u8; crate::crypto::SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Ok(Self {
            cipher: MediaCipher::uplink_from_session(token, nonce)?,
            session_id,
            counter: 0,
            nonce_base: crate::crypto::random_counter_base(),
        })
    }

    /// Seals one NACK into a datagram for the host's UDP sender port.
    ///
    /// Every call consumes a fresh counter. To send a request twice, send the
    /// returned bytes twice: the host's replay window drops the second copy
    /// when the first arrived, so the duplicate costs no extra retransmission.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty or oversized index list.
    pub fn seal_nack(&mut self, request: &NackRequest) -> Result<Vec<u8>, UplinkError> {
        let payload = encode_nack(request)?;
        let header = PacketHeader {
            packet_type: PacketType::Nack,
            flags: 0,
            session_id: self.session_id,
            sequence: u32::try_from(self.counter & u64::from(u32::MAX)).unwrap_or(0),
            frame_id: request.frame_id,
            pts_us: request.pts_us,
            frame_size: 0,
            fragment_index: 0,
            fragment_count: 0,
            fec_group_id: request.fec_group_id,
            fec_index: 0,
            fec_data_count: 0,
            fec_parity_count: 0,
            payload_len: u16::try_from(payload.len())
                .map_err(|_| PacketError::PayloadTooLarge(payload.len()))?,
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        };
        let plain = header.encode(&payload)?;
        let sealed = self.cipher.seal(
            self.session_id,
            self.nonce_base.wrapping_add(self.counter),
            &plain,
        )?;
        self.counter = self.counter.wrapping_add(1);
        Ok(sealed)
    }

    /// Seals one input payload (already encoded by the caller) for the host's
    /// UDP sender port (plan 10). The host's opener returns it from
    /// [`UplinkOpener::open_any`].
    ///
    /// # Errors
    ///
    /// Returns an error when the payload is too large or sealing fails.
    pub fn seal_input(&mut self, payload: &[u8]) -> Result<Vec<u8>, UplinkError> {
        let header = PacketHeader {
            packet_type: PacketType::Input,
            flags: 0,
            session_id: self.session_id,
            sequence: u32::try_from(self.counter & u64::from(u32::MAX)).unwrap_or(0),
            frame_id: 0,
            pts_us: 0,
            frame_size: 0,
            fragment_index: 0,
            fragment_count: 0,
            fec_group_id: 0,
            fec_index: 0,
            fec_data_count: 0,
            fec_parity_count: 0,
            payload_len: u16::try_from(payload.len())
                .map_err(|_| PacketError::PayloadTooLarge(payload.len()))?,
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        };
        let plain = header.encode(payload)?;
        let sealed = self.cipher.seal(
            self.session_id,
            self.nonce_base.wrapping_add(self.counter),
            &plain,
        )?;
        self.counter = self.counter.wrapping_add(1);
        Ok(sealed)
    }

    /// Seals an already encoded NACK payload, as produced by
    /// [`encode_nack`] and handed to platform clients for the TCP path.
    ///
    /// # Errors
    ///
    /// Returns an error when the payload is not a valid NACK.
    pub fn seal_encoded_nack(&mut self, payload: &[u8]) -> Result<Vec<u8>, UplinkError> {
        let request = decode_nack(payload)?;
        self.seal_nack(&request)
    }
}

/// One authenticated datagram from the viewer's uplink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UplinkMessage {
    /// A repair request for missing media.
    Nack(NackRequest),
    /// An encoded input batch (plan 10), handed to the host unchanged.
    Input(Vec<u8>),
}

/// Host side: authenticates, de-duplicates, and rate-limits uplink NACKs.
#[derive(Debug)]
pub struct UplinkOpener {
    cipher: MediaCipher,
    session_id: u32,
    replay: ReplayWindow,
    window_start: Option<Instant>,
    window_count: u32,
}

impl UplinkOpener {
    /// Creates an opener for one media session.
    ///
    /// # Errors
    ///
    /// Returns an error when the derived uplink key is invalid.
    pub fn from_token(session_id: u32, token: &[u8; 32]) -> Result<Self, CryptoError> {
        Ok(Self {
            cipher: MediaCipher::uplink_from_token(token)?,
            session_id,
            replay: ReplayWindow::default(),
            window_start: None,
            window_count: 0,
        })
    }

    /// Creates an opener keyed for one session (see [`UplinkSealer::from_session`]).
    ///
    /// # Errors
    ///
    /// Returns an error when the derived uplink key is invalid.
    pub fn from_session(
        session_id: u32,
        token: &[u8; 32],
        nonce: &[u8; crate::crypto::SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Ok(Self {
            cipher: MediaCipher::uplink_from_session(token, nonce)?,
            session_id,
            replay: ReplayWindow::default(),
            window_start: None,
            window_count: 0,
        })
    }

    /// Opens one datagram received on the sender socket.
    ///
    /// Plaintext datagrams (including the client's one-byte UDP punch) are
    /// rejected; the replay window only advances after authentication.
    ///
    /// # Errors
    ///
    /// Returns an error for unauthenticated, tampered, foreign, replayed,
    /// non-NACK, or rate-limited datagrams.
    pub fn open(&mut self, datagram: &[u8], now: Instant) -> Result<NackRequest, UplinkError> {
        match self.open_any(datagram, now)? {
            UplinkMessage::Nack(request) => Ok(request),
            UplinkMessage::Input(_) => Err(UplinkError::UnexpectedType(PacketType::Input)),
        }
    }

    /// Authenticates any uplink datagram the host understands (plan 10):
    /// NACKs and input. Every message still passes the replay window; only
    /// NACKs are rate-limited, because input is the point of the channel.
    ///
    /// # Errors
    ///
    /// [`UplinkError`] for an unauthenticated datagram, a wrong session, a
    /// replayed counter, or a type this host does not read.
    pub fn open_any(
        &mut self,
        datagram: &[u8],
        now: Instant,
    ) -> Result<UplinkMessage, UplinkError> {
        let (counter, plain) = self.cipher.open(self.session_id, datagram)?;
        let (header, payload) = PacketHeader::parse(&plain)?;
        if header.session_id != self.session_id {
            return Err(UplinkError::WrongSession(header.session_id));
        }
        match header.packet_type {
            PacketType::Nack => {
                let mut request = decode_nack(payload)?;
                if !self.replay.accept(counter) {
                    return Err(UplinkError::Replay);
                }
                if !self.admit(now) {
                    return Err(UplinkError::RateLimited);
                }
                request.pts_us = header.pts_us;
                Ok(UplinkMessage::Nack(request))
            }
            PacketType::Input => {
                if !self.replay.accept(counter) {
                    return Err(UplinkError::Replay);
                }
                Ok(UplinkMessage::Input(payload.to_vec()))
            }
            other => Err(UplinkError::UnexpectedType(other)),
        }
    }

    fn admit(&mut self, now: Instant) -> bool {
        let fresh = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= RATE_WINDOW);
        if fresh {
            self.window_start = Some(now);
            self.window_count = 0;
        }
        if self.window_count >= MAX_NACKS_PER_WINDOW {
            return false;
        }
        self.window_count += 1;
        true
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;

    const TOKEN: [u8; 32] = [9u8; 32];

    fn request(frame_id: u32) -> NackRequest {
        NackRequest {
            frame_id,
            pts_us: 1_234,
            fec_group_id: 2,
            indices: vec![0, 3],
        }
    }

    #[test]
    fn session_keyed_uplink_round_trips_and_rejects_other_keys() {
        let nonce = [5u8; crate::crypto::SESSION_NONCE_LEN];
        let mut sealer = UplinkSealer::from_session(11, &TOKEN, &nonce).unwrap();
        let mut opener = UplinkOpener::from_session(11, &TOKEN, &nonce).unwrap();
        let datagram = sealer.seal_nack(&request(4)).unwrap();
        let received = opener
            .open(&datagram, Instant::now())
            .expect("same session key opens");
        assert_eq!(received.frame_id, 4);

        // Another session's nonce, and the token-only key, both fail to open it.
        let other = [6u8; crate::crypto::SESSION_NONCE_LEN];
        let mut wrong_nonce = UplinkOpener::from_session(11, &TOKEN, &other).unwrap();
        assert!(wrong_nonce.open(&datagram, Instant::now()).is_err());
        let mut legacy = UplinkOpener::from_token(11, &TOKEN).unwrap();
        assert!(legacy.open(&datagram, Instant::now()).is_err());
    }

    #[test]
    fn sealed_nack_opens_on_the_host() {
        let mut sealer = UplinkSealer::from_token(11, &TOKEN).unwrap();
        let mut opener = UplinkOpener::from_token(11, &TOKEN).unwrap();
        let datagram = sealer.seal_nack(&request(5)).unwrap();
        assert!(datagram.len() <= crate::MAX_DATAGRAM_SIZE);
        let received = opener.open(&datagram, Instant::now()).unwrap();
        assert_eq!(received, request(5));

        let whole = NackRequest::whole_frame(6, 0);
        let encoded = encode_nack(&whole).unwrap();
        let datagram = sealer.seal_encoded_nack(&encoded).unwrap();
        assert!(
            opener
                .open(&datagram, Instant::now())
                .unwrap()
                .is_whole_frame()
        );
    }

    #[test]
    fn duplicate_copy_is_rejected_as_replay() {
        let mut sealer = UplinkSealer::from_token(11, &TOKEN).unwrap();
        let mut opener = UplinkOpener::from_token(11, &TOKEN).unwrap();
        let first = sealer.seal_nack(&request(1)).unwrap();
        let second = sealer.seal_nack(&request(2)).unwrap();
        let now = Instant::now();
        // Out of order is fine; the second copy of either is not.
        assert_eq!(opener.open(&second, now).unwrap().frame_id, 2);
        assert_eq!(opener.open(&first, now).unwrap().frame_id, 1);
        assert!(matches!(opener.open(&first, now), Err(UplinkError::Replay)));
        assert!(matches!(
            opener.open(&second, now),
            Err(UplinkError::Replay)
        ));
    }

    #[test]
    fn rejects_plaintext_tampered_foreign_and_downlink_datagrams() {
        let mut sealer = UplinkSealer::from_token(11, &TOKEN).unwrap();
        let mut opener = UplinkOpener::from_token(11, &TOKEN).unwrap();
        let now = Instant::now();

        // The client's one-byte UDP punch and a plaintext NACK.
        assert!(opener.open(&[0u8], now).is_err());
        let payload = encode_nack(&request(1)).unwrap();
        let plain = PacketHeader {
            packet_type: PacketType::Nack,
            flags: 0,
            session_id: 11,
            sequence: 0,
            frame_id: 1,
            pts_us: 0,
            frame_size: 0,
            fragment_index: 0,
            fragment_count: 0,
            fec_group_id: 2,
            fec_index: 0,
            fec_data_count: 0,
            fec_parity_count: 0,
            payload_len: u16::try_from(payload.len()).unwrap(),
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        }
        .encode(&payload)
        .unwrap();
        assert!(matches!(
            opener.open(&plain, now),
            Err(UplinkError::Crypto(CryptoError::NotAuthenticated))
        ));

        // A datagram sealed with the host's downlink key.
        let downlink = MediaCipher::from_token(&TOKEN).unwrap();
        let reflected = downlink.seal(11, 0, &plain).unwrap();
        assert!(opener.open(&reflected, now).is_err());

        // A bit flip anywhere in the sealed datagram.
        let mut tampered = sealer.seal_nack(&request(1)).unwrap();
        tampered[16] ^= 1;
        assert!(opener.open(&tampered, now).is_err());

        // Another session's sealer, and another pairing's key.
        let mut other = UplinkSealer::from_token(12, &TOKEN).unwrap();
        assert!(
            opener
                .open(&other.seal_nack(&request(1)).unwrap(), now)
                .is_err()
        );
        let mut stranger = UplinkSealer::from_token(11, &[1u8; 32]).unwrap();
        assert!(
            opener
                .open(&stranger.seal_nack(&request(1)).unwrap(), now)
                .is_err()
        );

        // None of the rejects advanced the replay window.
        assert!(
            opener
                .open(&sealer.seal_nack(&request(3)).unwrap(), now)
                .is_ok()
        );
    }

    #[test]
    fn rate_limit_bounds_accepted_nacks_per_window() {
        let mut sealer = UplinkSealer::from_token(11, &TOKEN).unwrap();
        let mut opener = UplinkOpener::from_token(11, &TOKEN).unwrap();
        let start = Instant::now();
        let mut accepted = 0;
        for frame in 0..(MAX_NACKS_PER_WINDOW + 20) {
            if opener
                .open(&sealer.seal_nack(&request(frame)).unwrap(), start)
                .is_ok()
            {
                accepted += 1;
            }
        }
        assert_eq!(accepted, MAX_NACKS_PER_WINDOW);
        let later = start + RATE_WINDOW;
        assert!(
            opener
                .open(&sealer.seal_nack(&request(1)).unwrap(), later)
                .is_ok()
        );
    }
}
