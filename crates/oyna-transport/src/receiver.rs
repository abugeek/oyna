//! Runtime receive state for one OYN2 UDP video session.
//!
//! This module deliberately does not own the UDP socket or the Tauri channel.
//! The platform client feeds it datagrams and asks it for NACKs and receiver
//! reports at its own cadence. Keeping the state machine here makes the loss,
//! arrival-gap, and feedback accounting testable without a network.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use crate::abr::ReceiverReport;
use crate::audio::AudioDatagram;
use crate::crypto::{AUTHENTICATED_FLAG, CryptoError, MediaCipher, ReplayWindow};
use crate::nack::{NackPolicy, NackRequest};
use crate::packet::{PacketHeader, PacketType};
use crate::reassembler::{CompletedFrame, FrameAssembler, Ingest, ReassemblyError};
use crate::uplink::UplinkSealer;

/// Keep enough inter-arrival samples for a stable p95 without unbounded growth.
const GAP_WINDOW: usize = 256;
const MAX_PENDING_REORDER_FRAMES: usize = 64;

const fn is_frame_newer(a: u32, b: u32) -> bool {
    let delta = a.wrapping_sub(b);
    delta != 0 && delta < u32::MAX / 2
}

pub(crate) const fn is_frame_older(a: u32, b: u32) -> bool {
    is_frame_newer(b, a)
}
/// Audio datagrams waiting for [`Receiver::take_audio`]. One second of 20 ms
/// frames; the caller drains after every ingest.
const AUDIO_INBOX: usize = 50;
/// Consecutive UDP NACKs without any retransmission arriving, and the time
/// they must span, before the receiver stops offering the UDP uplink. A host
/// firewall that drops inbound datagrams would otherwise silently starve every
/// repair; falling back to TCP NACKs restores the previous behaviour. Both
/// bounds are generous because NACKs for frames the host already evicted are
/// legitimately unanswered.
const UPLINK_GIVE_UP_NACKS: u32 = 48;
const UPLINK_GIVE_UP_AFTER: Duration = Duration::from_secs(3);

/// Where a paired session's media keys come from: the pairing token alone (older
/// peers) or the token plus the host's per-session nonce.
#[derive(Clone, Copy)]
struct SessionKeys<'a> {
    token: &'a [u8; 32],
    nonce: Option<&'a [u8; crate::crypto::SESSION_NONCE_LEN]>,
}

/// Runtime receive state for one OYN2 session.
#[derive(Debug)]
pub struct Receiver {
    session_id: u32,
    assembler: FrameAssembler,
    cipher: Option<MediaCipher>,
    replay: ReplayWindow,
    last_arrival: Option<Instant>,
    gaps_us: VecDeque<u32>,
    started_at: Option<Instant>,
    delays_us: VecDeque<i32>,
    received_packets: u32,
    lost_packets: u32,
    nack_requests: u32,
    audio: VecDeque<AudioDatagram>,
    malformed_audio: u64,
    uplink: Option<UplinkSealer>,
    uplink_nack_disabled: bool,
    uplink_unanswered: u32,
    uplink_unanswered_since: Option<Instant>,
    decrypt_buf: Vec<u8>,
}

impl Receiver {
    /// Creates a receiver for `session_id`.
    #[must_use]
    pub fn new(session_id: u32) -> Self {
        Self::with_limits(session_id, 8, crate::packet::MAX_FRAME_SIZE)
    }

    /// Creates a receiver with platform-specific memory bounds.
    #[must_use]
    pub fn with_limits(session_id: u32, max_frames: usize, max_frame_size: usize) -> Self {
        Self::build_inner(session_id, max_frames, max_frame_size, None, None)
    }

    /// Creates a receiver that only accepts authenticated OYN2 datagrams.
    ///
    /// # Errors
    ///
    /// Returns an error when the derived media key is invalid.
    pub fn with_token(session_id: u32, token: &[u8; 32]) -> Result<Self, CryptoError> {
        Self::build(
            session_id,
            8,
            crate::packet::MAX_FRAME_SIZE,
            Some(SessionKeys { token, nonce: None }),
        )
    }

    /// Creates a receiver for a session whose media key was derived from the pairing
    /// token and the host's per-session nonce (see `SESSION_KEYS`).
    ///
    /// # Errors
    ///
    /// Returns an error when the derived media key is invalid.
    pub fn with_session_keys(
        session_id: u32,
        token: &[u8; 32],
        nonce: &[u8; crate::crypto::SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Self::build(
            session_id,
            8,
            crate::packet::MAX_FRAME_SIZE,
            Some(SessionKeys {
                token,
                nonce: Some(nonce),
            }),
        )
    }

    /// Creates an authenticated receiver with platform-specific memory bounds.
    ///
    /// # Errors
    ///
    /// Returns an error when the derived media key is invalid.
    pub fn with_limits_and_token(
        session_id: u32,
        max_frames: usize,
        max_frame_size: usize,
        token: &[u8; 32],
    ) -> Result<Self, CryptoError> {
        Self::build(
            session_id,
            max_frames,
            max_frame_size,
            Some(SessionKeys { token, nonce: None }),
        )
    }

    /// Creates an authenticated receiver with platform-specific memory bounds
    /// and per-session keys (`SESSION_KEYS`).
    ///
    /// # Errors
    ///
    /// Returns an error when the derived media key is invalid.
    pub fn with_limits_and_session_keys(
        session_id: u32,
        max_frames: usize,
        max_frame_size: usize,
        token: &[u8; 32],
        nonce: &[u8; crate::crypto::SESSION_NONCE_LEN],
    ) -> Result<Self, CryptoError> {
        Self::build(
            session_id,
            max_frames,
            max_frame_size,
            Some(SessionKeys {
                token,
                nonce: Some(nonce),
            }),
        )
    }

    fn build(
        session_id: u32,
        max_frames: usize,
        max_frame_size: usize,
        keys: Option<SessionKeys<'_>>,
    ) -> Result<Self, CryptoError> {
        let cipher = keys
            .map(|keys| match keys.nonce {
                Some(nonce) => MediaCipher::from_session(keys.token, nonce),
                None => MediaCipher::from_token(keys.token),
            })
            .transpose()?;
        let uplink = keys
            .map(|keys| match keys.nonce {
                Some(nonce) => UplinkSealer::from_session(session_id, keys.token, nonce),
                None => UplinkSealer::from_token(session_id, keys.token),
            })
            .transpose()?;
        Ok(Self::build_inner(
            session_id,
            max_frames,
            max_frame_size,
            cipher,
            uplink,
        ))
    }

    fn build_inner(
        session_id: u32,
        max_frames: usize,
        max_frame_size: usize,
        cipher: Option<MediaCipher>,
        uplink: Option<UplinkSealer>,
    ) -> Self {
        Self {
            session_id,
            assembler: FrameAssembler::with_limits(session_id, max_frames, max_frame_size),
            cipher,
            replay: ReplayWindow::default(),
            last_arrival: None,
            gaps_us: VecDeque::with_capacity(GAP_WINDOW),
            started_at: None,
            delays_us: VecDeque::with_capacity(GAP_WINDOW),
            received_packets: 0,
            lost_packets: 0,
            nack_requests: 0,
            audio: VecDeque::new(),
            malformed_audio: 0,
            uplink,
            uplink_nack_disabled: false,
            uplink_unanswered: 0,
            uplink_unanswered_since: None,
            decrypt_buf: Vec::with_capacity(crate::packet::MAX_DATAGRAM_SIZE),
        }
    }

    /// Ingests one UDP datagram.
    ///
    /// Duplicate, foreign-session, and non-media datagrams are ignored by the
    /// assembler and do not advance the arrival-gap histogram. When this
    /// receiver was created with a pairing token, datagrams must be
    /// authenticated; plaintext datagrams are rejected.
    ///
    /// # Errors
    ///
    /// Propagates framing, authentication, and reassembly errors.
    pub fn ingest_datagram(
        &mut self,
        datagram: &[u8],
        now: Instant,
    ) -> Result<Option<CompletedFrame>, ReassemblyError> {
        if self.cipher.is_some() {
            let mut buf = std::mem::take(&mut self.decrypt_buf);
            let result = (|| {
                let Some(cipher) = self.cipher.as_ref() else {
                    return Ok(None);
                };
                let (counter, header, header_len) =
                    cipher.open_into_parsed(self.session_id, datagram, &mut buf)?;
                if !self.replay.accept(counter) {
                    return Ok(None);
                }
                let payload = buf
                    .get(header_len..)
                    .ok_or(crate::packet::PacketError::TooShort(buf.len()))?;
                self.ingest_media(header, payload, now)
            })();
            self.decrypt_buf = buf;
            return result;
        }

        let (header, payload) = PacketHeader::parse(datagram)?;
        if header.flags & AUTHENTICATED_FLAG != 0 {
            return Err(CryptoError::NotAuthenticated.into());
        }
        self.ingest_media(header, payload, now)
    }

    fn ingest_media(
        &mut self,
        header: PacketHeader,
        payload: &[u8],
        now: Instant,
    ) -> Result<Option<CompletedFrame>, ReassemblyError> {
        if header.is_retransmit() {
            // Any repair (video or audio) proves the UDP uplink is answered.
            self.uplink_unanswered = 0;
            self.uplink_unanswered_since = None;
        }
        if header.packet_type == PacketType::Audio {
            self.ingest_audio(&header, payload);
            return Ok(None);
        }
        if !header.packet_type.is_media() {
            return Ok(None);
        }
        self.note_arrival(now);
        if let Some(send_time_us) = header.send_time_us {
            let start = *self.started_at.get_or_insert(now);
            let elapsed = now.saturating_duration_since(start).as_micros();
            let recv_time_us = u32::try_from(elapsed & u128::from(u32::MAX)).unwrap_or(0);
            let transit_delay = recv_time_us.wrapping_sub(send_time_us).cast_signed();
            if self.delays_us.len() == GAP_WINDOW {
                self.delays_us.pop_front();
            }
            self.delays_us.push_back(transit_delay);
        }
        self.received_packets = self.received_packets.saturating_add(1);
        match self.assembler.ingest(header, payload)? {
            Ingest::Frame(frame) => Ok(Some(frame)),
            Ingest::Incomplete | Ingest::Duplicate | Ingest::Ignored => Ok(None),
        }
    }

    /// Audio datagrams are kept apart from video: they never touch the
    /// assembler, the packet-loss counters, or the arrival-gap histogram that
    /// drive the video ABR.
    fn ingest_audio(&mut self, header: &PacketHeader, payload: &[u8]) {
        if header.session_id != self.session_id {
            return;
        }
        match AudioDatagram::from_packet(header, payload) {
            Ok(datagram) => {
                if self.audio.len() == AUDIO_INBOX {
                    self.audio.pop_front();
                }
                self.audio.push_back(datagram);
            }
            Err(_) => self.malformed_audio += 1,
        }
    }

    /// Returns the oldest received audio datagram, if any.
    pub fn take_audio(&mut self) -> Option<AudioDatagram> {
        self.audio.pop_front()
    }

    /// Audio datagrams rejected for a bad checksum or payload.
    #[must_use]
    pub const fn malformed_audio(&self) -> u64 {
        self.malformed_audio
    }

    /// Smoothed NACK-to-repair round-trip time, once measured.
    #[must_use]
    pub const fn rtt(&self) -> Option<Duration> {
        self.assembler.srtt()
    }

    /// Smoothed NACK-to-repair round-trip time if observed recently.
    #[must_use]
    pub fn rtt_at(&self, now: Instant) -> Option<Duration> {
        self.assembler.srtt_at(now)
    }

    /// Returns NACKs whose grace period has expired.
    pub fn nack_candidates(&mut self, now: Instant, policy: NackPolicy) -> Vec<NackRequest> {
        let requests = self.assembler.nack_candidates(now, policy);
        self.nack_requests = self
            .nack_requests
            .saturating_add(u32::try_from(requests.len()).unwrap_or(u32::MAX));
        // `lost_packets` is the ABR's loss signal, so it counts each lost packet
        // once. Summing the requested indices instead would multiply a loss by
        // the number of NACK retries (`NackPolicy::max_requests`).
        self.lost_packets = self
            .lost_packets
            .saturating_add(self.assembler.take_newly_missing());
        requests
    }

    /// Seals one input payload (already encoded, plan 10) into a datagram for
    /// the host's UDP sender port.
    ///
    /// The input and the NACKs share one uplink sealer, and therefore one
    /// counter and one nonce space: the host's opener keeps a single replay
    /// window for both, and two independent sealer counters would land outside
    /// each other's 128-packet window and be rejected. Returns `None` when the
    /// session has no sealed uplink (plain or legacy media) or the payload is
    /// too large.
    #[must_use]
    pub fn seal_uplink_input(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        self.uplink.as_mut()?.seal_input(payload).ok()
    }

    /// Seals an encoded NACK (as returned for the TCP control path) into a
    /// datagram for the host's UDP sender port.
    ///
    /// Returns `None` when the NACK must go over TCP instead: the session is
    /// not paired (uplink datagrams are never sent in plaintext), the payload
    /// is malformed, or many UDP NACKs in a row have gone unanswered. The
    /// caller should send the returned bytes twice a few milliseconds apart;
    /// the host drops whichever copy arrives second.
    pub fn seal_uplink_nack(&mut self, encoded: &[u8], now: Instant) -> Option<Vec<u8>> {
        if self.uplink_nack_disabled {
            return None;
        }
        let sealer = self.uplink.as_mut()?;
        if self.uplink_unanswered >= UPLINK_GIVE_UP_NACKS
            && self
                .uplink_unanswered_since
                .is_some_and(|since| now.saturating_duration_since(since) >= UPLINK_GIVE_UP_AFTER)
        {
            // Only disable UDP NACKs so low-latency UDP input continues working.
            self.uplink_nack_disabled = true;
            return None;
        }
        let datagram = sealer.seal_encoded_nack(encoded).ok()?;
        self.uplink_unanswered = self.uplink_unanswered.saturating_add(1);
        self.uplink_unanswered_since.get_or_insert(now);
        Some(datagram)
    }

    /// Builds a receiver report for the interval since the previous report.
    ///
    /// `decode_queue` and `playout_queue` are left at zero because the Rust
    /// transport does not own the WebCodecs queue. The UI can supply them in a
    /// later feedback revision.
    pub fn report(&mut self, _now: Instant) -> ReceiverReport {
        let delay_gradient_us = self.delay_gradient_us();
        let fec_recovered_packets = self.assembler.take_fec_recovered();
        let report = ReceiverReport {
            received_packets: self.received_packets,
            lost_packets: self.lost_packets,
            nack_requests: self.nack_requests,
            fec_recovered_packets,
            // The NACK repair time is not reported here: it includes any time
            // the client radio was unavailable (e.g. Bluetooth coexistence),
            // and the ABR treats RTT as congestion and would cut quality for
            // an outage that a lower bitrate cannot fix.
            rtt_ms: 0,
            arrival_gap_p95_ms: self.arrival_gap_p95_ms(),
            decode_queue: 0,
            playout_queue: 0,
            delay_gradient_us,
        };
        self.received_packets = 0;
        self.lost_packets = 0;
        self.nack_requests = 0;
        self.gaps_us.clear();
        self.delays_us.clear();
        report
    }

    fn delay_gradient_us(&self) -> i32 {
        let count = self.delays_us.len();
        if count < 2 {
            return 0;
        }
        let k = (count / 4).max(1);
        let mut start_samples: Vec<i32> = self.delays_us.iter().take(k).copied().collect();
        let mut end_samples: Vec<i32> = self.delays_us.iter().rev().take(k).copied().collect();
        start_samples.sort_unstable();
        end_samples.sort_unstable();
        let d_start = i64::from(start_samples.get(k / 2).copied().unwrap_or(0));
        let d_end = i64::from(end_samples.get(k / 2).copied().unwrap_or(0));
        i32::try_from(d_end - d_start).unwrap_or(if d_end > d_start { i32::MAX } else { i32::MIN })
    }

    fn note_arrival(&mut self, now: Instant) {
        if let Some(previous) = self.last_arrival {
            let gap = now.saturating_duration_since(previous).as_micros();
            let gap = u32::try_from(gap).unwrap_or(u32::MAX);
            if self.gaps_us.len() == GAP_WINDOW {
                self.gaps_us.pop_front();
            }
            self.gaps_us.push_back(gap);
        }
        self.last_arrival = Some(now);
    }

    fn arrival_gap_p95_ms(&self) -> u32 {
        if self.gaps_us.is_empty() {
            return 0;
        }
        let mut sorted: Vec<u32> = self.gaps_us.iter().copied().collect();
        sorted.sort_unstable();
        let index = (sorted.len() * 95 / 100).min(sorted.len() - 1);
        let micros = sorted.get(index).copied().unwrap_or(0);
        micros.saturating_add(500) / 1_000
    }
}

/// Frames emitted by [`FrameReorderer`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReorderOutput {
    /// Frames ready for the decoder, in frame-id order.
    pub frames: Vec<CompletedFrame>,
    /// A gap forced the reorderer to wait for a fresh keyframe.
    pub needs_keyframe: bool,
}

/// Restores frame-id order after UDP reordering.
///
/// WebCodecs expects decode order. The assembler completes a frame as soon as
/// FEC/NACK makes it whole, so a later frame can finish first. This buffer holds
/// completed frames until their predecessor arrives. If the gap outlives the
/// grace period, it jumps to the next complete keyframe (or waits for one) and
/// asks the caller to request a fresh keyframe rather than feeding the decoder
/// an undecodable inter-frame.
#[derive(Debug, Default)]
pub struct FrameReorderer {
    next_frame_id: Option<u32>,
    pending: BTreeMap<u32, CompletedFrame>,
    pending_since: Option<Instant>,
    waiting_for_keyframe: bool,
    /// When the last keyframe request went out, so a request that is lost (or
    /// answered while the receiver is still coming up) is repeated instead of
    /// freezing the picture until the host's next periodic IDR.
    last_keyframe_request: Option<Instant>,
    grace: Duration,
}

/// How long to wait before asking for another keyframe while still stuck.
const KEYFRAME_REQUEST_RETRY: Duration = Duration::from_millis(300);

impl FrameReorderer {
    /// Creates a reorderer with a 12 ms default grace.
    #[must_use]
    pub fn new() -> Self {
        Self {
            grace: Duration::from_millis(12),
            ..Self::default()
        }
    }

    /// Creates a reorderer with an explicit grace period.
    #[must_use]
    pub fn with_grace(grace: Duration) -> Self {
        Self {
            grace,
            ..Self::default()
        }
    }

    /// Changes how long a gap may stall later frames before the reorderer
    /// gives up on it and skips to the next keyframe.
    pub fn set_grace(&mut self, grace: Duration) {
        self.grace = grace;
    }

    /// Discards queued pending frames and waits for a fresh keyframe before
    /// emitting any further inter-frames.
    pub fn await_keyframe(&mut self) {
        self.pending.clear();
        self.next_frame_id = None;
        self.pending_since = None;
        self.waiting_for_keyframe = true;
    }

    /// Inserts one completed frame and returns every frame now ready.
    pub fn push(&mut self, frame: CompletedFrame, now: Instant) -> ReorderOutput {
        let Some(next) = self.next_frame_id else {
            // Never start a decoder on a P-frame. If the initial keyframe was
            // lost, wait for a fresh IDR instead of feeding WebCodecs a frame
            // whose reference never arrived.
            if !frame.keyframe {
                self.waiting_for_keyframe = true;
                let request = self.keyframe_request_due(now);
                return ReorderOutput {
                    frames: Vec::new(),
                    needs_keyframe: request,
                };
            }
            self.waiting_for_keyframe = false;
            self.last_keyframe_request = None;
            self.next_frame_id = Some(frame.frame_id);
            self.pending.insert(frame.frame_id, frame);
            return self.drain(now);
        };

        if is_frame_older(frame.frame_id, next) {
            return ReorderOutput::default();
        }
        if frame.keyframe {
            self.waiting_for_keyframe = false;
            self.last_keyframe_request = None;
            if is_frame_newer(frame.frame_id, next) {
                // A fresh keyframe starts a new decodable GOP. Drop older
                // pending frames that would keep the decoder stuck on a gap.
                self.pending
                    .retain(|frame_id, _| !is_frame_older(*frame_id, frame.frame_id));
                self.next_frame_id = Some(frame.frame_id);
            }
        }
        if !self.pending.contains_key(&frame.frame_id)
            && self.pending.len() >= MAX_PENDING_REORDER_FRAMES
        {
            // Bounded reorder queue: if a massive gap piles up > 64 completed
            // frames without draining, reset and request a fresh keyframe
            // rather than growing memory without bound.
            self.await_keyframe();
            let request = self.keyframe_request_due(now);
            return ReorderOutput {
                frames: Vec::new(),
                needs_keyframe: request,
            };
        }
        self.pending.insert(frame.frame_id, frame);
        if self.pending_since.is_none() {
            self.pending_since = Some(now);
        }
        self.drain(now)
    }

    /// Releases frames whose reorder grace has expired.
    ///
    /// Call this on a short timer so a missing predecessor cannot stall the
    /// stream when no further datagrams arrive.
    pub fn flush(&mut self, now: Instant) -> ReorderOutput {
        let expired = self
            .pending_since
            .is_some_and(|since| now.saturating_duration_since(since) >= self.grace);
        if !expired || self.pending.is_empty() {
            return ReorderOutput::default();
        }
        let base = self.next_frame_id.unwrap_or(0);
        let Some(next_keyframe) = self
            .pending
            .iter()
            .filter(|(_, frame)| frame.keyframe)
            .min_by_key(|(frame_id, _)| frame_id.wrapping_sub(base))
            .map(|(frame_id, _)| *frame_id)
        else {
            self.pending.clear();
            self.next_frame_id = None;
            self.pending_since = None;
            self.keyframe_request_due(now);
            return ReorderOutput {
                frames: Vec::new(),
                needs_keyframe: true,
            };
        };
        self.pending
            .retain(|frame_id, _| !is_frame_older(*frame_id, next_keyframe));
        self.next_frame_id = Some(next_keyframe);
        self.waiting_for_keyframe = false;
        self.last_keyframe_request = None;
        self.drain(now)
    }

    /// True when a keyframe should be requested again: the first time, and then
    /// at most every [`KEYFRAME_REQUEST_RETRY`].
    fn keyframe_request_due(&mut self, now: Instant) -> bool {
        let due = self
            .last_keyframe_request
            .is_none_or(|last| now.saturating_duration_since(last) >= KEYFRAME_REQUEST_RETRY);
        if due {
            self.last_keyframe_request = Some(now);
        }
        due
    }

    fn drain(&mut self, now: Instant) -> ReorderOutput {
        let mut frames = Vec::new();
        while let Some(next) = self.next_frame_id {
            let Some(frame) = self.pending.remove(&next) else {
                break;
            };
            frames.push(frame);
            self.next_frame_id = Some(next.wrapping_add(1));
        }
        if self.pending.is_empty() {
            self.pending_since = None;
        } else if self.pending_since.is_none() || !frames.is_empty() {
            // Progress resets the clock: a later gap gets its own full grace
            // instead of inheriting the time already spent on a repaired one.
            self.pending_since = Some(now);
        }
        ReorderOutput {
            frames,
            needs_keyframe: false,
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;
    use crate::crypto::MediaCipher;
    use crate::fec::FecConfig;
    use crate::fragment::{Fragmenter, FrameRef};
    use crate::packet::{HEADER_SIZE, PacketHeader};
    use std::time::Duration;

    fn packets(session: u32, frame_id: u32, data: &[u8]) -> Vec<Vec<u8>> {
        let mut fragmenter =
            Fragmenter::new(session, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        fragmenter
            .fragment(FrameRef {
                frame_id,
                pts_us: 42,
                keyframe: true,
                data,
                input_seq: None,
            })
            .unwrap()
    }

    fn frame(frame_id: u32, keyframe: bool) -> CompletedFrame {
        CompletedFrame {
            frame_id,
            pts_us: frame_id.wrapping_mul(1_000),
            keyframe,
            data: vec![frame_id as u8],
            input_seq: None,
        }
    }

    #[test]
    fn authenticated_receiver_rejects_plaintext_and_accepts_sealed() {
        let token = [7u8; 32];
        let mut receiver = Receiver::with_token(9, &token).expect("receiver");
        let packets = packets(9, 1, b"frame");
        let now = Instant::now();
        assert!(receiver.ingest_datagram(&packets[0], now).is_err());

        let cipher = MediaCipher::from_token(&token).expect("cipher");
        let sealed = cipher.seal(9, 0, &packets[0]).expect("seal");
        assert!(receiver.ingest_datagram(&sealed, now).is_ok());
        assert!(receiver.ingest_datagram(&sealed, now).is_ok());
    }

    fn audio_wire(session: u32, sequence: u32) -> Vec<u8> {
        crate::audio::AudioDatagram {
            encoding: crate::audio::AUDIO_ENCODING_OPUS,
            channels: 2,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![crate::audio::AudioFrame {
                sequence,
                pts_us: u64::from(sequence) * 20_000,
                data: vec![0xFC, 1, 2, 3],
            }],
        }
        .encode_datagram(session)
        .expect("audio datagram")
    }

    #[test]
    fn audio_datagrams_are_sealed_kept_apart_from_video_and_session_checked() {
        let token = [3u8; 32];
        let mut receiver = Receiver::with_token(11, &token).expect("receiver");
        let now = Instant::now();
        let plaintext = audio_wire(11, 4);
        assert!(
            receiver.ingest_datagram(&plaintext, now).is_err(),
            "paired audio must never be accepted in plaintext"
        );
        let cipher = MediaCipher::from_token(&token).expect("cipher");
        let sealed = cipher.seal(11, 0, &plaintext).expect("seal");
        assert!(
            receiver
                .ingest_datagram(&sealed, now)
                .expect("ingest")
                .is_none()
        );
        let audio = receiver.take_audio().expect("audio datagram");
        assert_eq!(audio.frames[0].sequence, 4);
        assert!(receiver.take_audio().is_none());

        let foreign = cipher.seal(11, 1, &audio_wire(12, 5)).expect("seal");
        assert!(receiver.ingest_datagram(&foreign, now).is_ok());
        assert!(
            receiver.take_audio().is_none(),
            "other session ids are ignored"
        );

        let report = receiver.report(now);
        assert_eq!(report.received_packets, 0, "audio is not video ABR input");
    }

    #[test]
    fn uplink_nacks_are_sealed_only_for_paired_sessions() {
        let encoded = crate::encode_nack(&NackRequest::whole_frame(4, 0)).unwrap();
        let now = Instant::now();
        // Unpaired: no plaintext uplink, the caller keeps using TCP.
        let mut plain = Receiver::new(9);
        assert!(plain.seal_uplink_nack(&encoded, now).is_none());

        let token = [7u8; 32];
        let mut receiver = Receiver::with_token(9, &token).unwrap();
        assert!(receiver.seal_uplink_nack(&[1, 2], now).is_none());
        let sealed = receiver.seal_uplink_nack(&encoded, now).unwrap();
        let mut opener = crate::uplink::UplinkOpener::from_token(9, &token).unwrap();
        let request = opener.open(&sealed, now).unwrap();
        assert!(request.is_whole_frame());
        assert_eq!(request.frame_id, 4);
    }

    #[test]
    fn unanswered_uplink_falls_back_to_tcp_unless_repairs_arrive() {
        let token = [7u8; 32];
        let encoded = crate::encode_nack(&NackRequest::whole_frame(4, 0)).unwrap();
        let start = Instant::now();
        let mut receiver = Receiver::with_token(9, &token).unwrap();
        for _ in 0..UPLINK_GIVE_UP_NACKS {
            assert!(receiver.seal_uplink_nack(&encoded, start).is_some());
        }
        // Many unanswered NACKs in a burst are not enough on their own.
        assert!(receiver.seal_uplink_nack(&encoded, start).is_some());

        // A retransmission arriving proves the uplink works and resets it.
        let cipher = MediaCipher::from_token(&token).unwrap();
        let mut repair = packets(9, 1, b"frame").remove(0);
        repair[5] |= crate::packet::PacketFlags::RETRANSMIT;
        let sealed = cipher.seal(9, 0, &repair).unwrap();
        receiver.ingest_datagram(&sealed, start).unwrap();
        let later = start + UPLINK_GIVE_UP_AFTER;
        assert!(receiver.seal_uplink_nack(&encoded, later).is_some());

        // Sustained silence: give up and stay on TCP for the session.
        for _ in 0..UPLINK_GIVE_UP_NACKS {
            receiver.seal_uplink_nack(&encoded, later);
        }
        let much_later = later + UPLINK_GIVE_UP_AFTER;
        assert!(receiver.seal_uplink_nack(&encoded, much_later).is_none());
        receiver
            .ingest_datagram(&cipher.seal(9, 1, &repair).unwrap(), much_later)
            .unwrap();
        assert!(receiver.seal_uplink_nack(&encoded, much_later).is_none());
    }

    #[test]
    fn audio_nacks_use_the_uplink_and_audio_repairs_keep_it_alive() {
        let token = [7u8; 32];
        let audio_nack = crate::encode_nack(&NackRequest {
            frame_id: 40,
            pts_us: 0,
            fec_group_id: crate::audio::AUDIO_NACK_GROUP,
            indices: vec![0, 1, 2],
        })
        .unwrap();
        let start = Instant::now();
        let mut receiver = Receiver::with_token(9, &token).unwrap();
        let sealed = receiver.seal_uplink_nack(&audio_nack, start).unwrap();
        let mut opener = crate::uplink::UplinkOpener::from_token(9, &token).unwrap();
        let request = opener.open(&sealed, start).unwrap();
        assert_eq!(request.fec_group_id, crate::audio::AUDIO_NACK_GROUP);
        assert_eq!(request.indices, vec![0, 1, 2]);

        for _ in 1..UPLINK_GIVE_UP_NACKS {
            receiver.seal_uplink_nack(&audio_nack, start);
        }
        // An audio repair (no video retransmit at all) answers the uplink.
        let cipher = MediaCipher::from_token(&token).unwrap();
        let mut repair = audio_wire(9, 40);
        repair[5] |= crate::packet::PacketFlags::RETRANSMIT;
        receiver
            .ingest_datagram(&cipher.seal(9, 0, &repair).unwrap(), start)
            .unwrap();
        assert!(receiver.take_audio().is_some());
        let later = start + UPLINK_GIVE_UP_AFTER;
        assert!(receiver.seal_uplink_nack(&audio_nack, later).is_some());
    }

    #[test]
    fn reorders_completed_frames_and_waits_for_a_gap() {
        let mut reorderer = FrameReorderer::new();
        let now = Instant::now();
        assert_eq!(reorderer.push(frame(1, true), now).frames.len(), 1);

        let out = reorderer.push(frame(3, false), now);
        assert_eq!(out.frames.len(), 0);

        let out = reorderer.push(frame(2, false), now + Duration::from_millis(1));
        assert_eq!(
            out.frames
                .iter()
                .map(|item| item.frame_id)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[test]
    fn waits_for_a_keyframe_before_starting_a_stream() {
        let mut reorderer = FrameReorderer::new();
        let now = Instant::now();
        let out = reorderer.push(frame(7, false), now);
        assert_eq!(out.frames.len(), 0);
        assert!(out.needs_keyframe);

        let out = reorderer.push(frame(9, true), now + Duration::from_millis(1));
        assert_eq!(
            out.frames
                .iter()
                .map(|item| item.frame_id)
                .collect::<Vec<_>>(),
            vec![9]
        );
    }

    #[test]
    fn a_lost_keyframe_request_is_repeated_instead_of_freezing() {
        // The first request can be answered while the receiver is still coming
        // up, or the IDR can be lost. The picture must not then wait for the
        // host's next periodic keyframe (up to ten seconds).
        let mut reorderer = FrameReorderer::new();
        let start = Instant::now();
        assert!(reorderer.push(frame(3, false), start).needs_keyframe);
        let quiet = reorderer.push(frame(4, false), start + Duration::from_millis(100));
        assert!(
            !quiet.needs_keyframe,
            "a retry inside the window would only duplicate traffic"
        );
        let retry = reorderer.push(frame(5, false), start + Duration::from_millis(310));
        assert!(retry.needs_keyframe, "the request is repeated after 300 ms");

        let out = reorderer.push(frame(6, true), start + Duration::from_millis(320));
        assert_eq!(
            out.frames
                .iter()
                .map(|item| item.frame_id)
                .collect::<Vec<_>>(),
            vec![6]
        );
        // Once recovered, a later gap is handled by the grace timer again
        // rather than being reported as a start-up wait.
        let held = reorderer.push(frame(20, false), start + Duration::from_secs(5));
        assert_eq!(held.frames.len(), 0);
        assert!(!held.needs_keyframe);
    }

    #[test]
    fn jumps_to_a_keyframe_when_a_gap_outlives_the_grace() {
        let mut reorderer = FrameReorderer::with_grace(Duration::from_millis(5));
        let now = Instant::now();
        assert_eq!(reorderer.push(frame(1, true), now).frames.len(), 1);
        assert_eq!(reorderer.push(frame(3, false), now).frames.len(), 0);
        let out = reorderer.flush(now + Duration::from_millis(5));
        assert_eq!(out.frames.len(), 0);
        assert!(out.needs_keyframe);
    }

    #[test]
    fn assembles_and_accounts_for_one_frame() {
        let packets = packets(9, 7, &(0..37).collect::<Vec<u8>>());
        let mut receiver = Receiver::new(9);
        let start = Instant::now();
        let mut completed = None;
        for (index, packet) in packets.iter().enumerate() {
            if let Some(frame) = receiver
                .ingest_datagram(packet, start + Duration::from_millis(index as u64))
                .unwrap()
            {
                completed = Some(frame);
            }
        }
        let frame = completed.expect("frame should complete");
        assert_eq!(frame.frame_id, 7);
        assert_eq!(frame.data, (0..37).collect::<Vec<u8>>());

        let report = receiver.report(start + Duration::from_millis(20));
        assert!(report.received_packets > 0);
        assert_eq!(report.lost_packets, 0);
        assert_eq!(report.nack_requests, 0);
    }

    #[test]
    fn accounts_for_nacks_and_resets_the_interval() {
        let packets = packets(9, 7, &(0..37).collect::<Vec<u8>>());
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let (header, _) = PacketHeader::parse(packet).unwrap();
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && u16::from(header.fec_index) < 3)
            })
            .collect();
        let mut receiver = Receiver::new(9);
        let start = Instant::now();
        for (index, packet) in kept.iter().enumerate() {
            receiver
                .ingest_datagram(packet, start + Duration::from_millis(index as u64))
                .unwrap();
        }
        let policy = NackPolicy::new(
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(2),
            2,
        )
        .unwrap();
        let requests = receiver.nack_candidates(start + Duration::from_millis(20), policy);
        assert_eq!(requests.len(), 1);
        let report = receiver.report(start + Duration::from_millis(100));
        assert_eq!(report.nack_requests, 1);
        assert_eq!(
            report.lost_packets,
            u32::try_from(requests[0].indices.len()).unwrap()
        );
        let next = receiver.report(start + Duration::from_millis(200));
        assert_eq!(next.nack_requests, 0);
    }

    #[test]
    fn a_retried_nack_does_not_multiply_the_reported_loss() {
        let packets = packets(9, 7, &(0..37).collect::<Vec<u8>>());
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let (header, _) = PacketHeader::parse(packet).unwrap();
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && u16::from(header.fec_index) < 3)
            })
            .collect();
        let mut receiver = Receiver::new(9);
        let start = Instant::now();
        for (index, packet) in kept.iter().enumerate() {
            receiver
                .ingest_datagram(packet, start + Duration::from_millis(index as u64))
                .unwrap();
        }
        let policy = NackPolicy::new(
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(2),
            4,
        )
        .unwrap();
        let first = receiver.nack_candidates(start + Duration::from_millis(20), policy);
        let second = receiver.nack_candidates(start + Duration::from_millis(40), policy);
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1, "the retry must still be requested");
        let report = receiver.report(start + Duration::from_millis(100));
        assert_eq!(report.nack_requests, 2);
        assert_eq!(
            report.lost_packets,
            u32::try_from(first[0].indices.len()).unwrap(),
            "one lost packet counted once, not once per NACK retry"
        );
    }

    #[test]
    fn computes_delay_gradient_from_stamped_packets() {
        let mut receiver = Receiver::new(10);
        let start = Instant::now();
        let payload = vec![0xaa; 20];
        let checksum = crate::packet::frame_checksum(&payload);

        // First 4 packets sent at send_time 0, arriving at delay ~5ms (5,000 us)
        for i in 0..4 {
            let header = PacketHeader {
                packet_type: PacketType::Video,
                flags: 0,
                session_id: 10,
                sequence: i,
                frame_id: 1,
                pts_us: 0,
                frame_size: 20,
                fragment_index: i as u16,
                fragment_count: 8,
                fec_group_id: 0,
                fec_index: i as u8,
                fec_data_count: 8,
                fec_parity_count: 0,
                payload_len: 20,
                frame_checksum: checksum,
                send_time_us: Some(i * 1_000),
                input_seq: None,
            };
            let datagram = header.encode(&payload).unwrap();
            let arrival = start + Duration::from_micros(u64::from(i * 1_000 + 5_000));
            receiver.ingest_datagram(&datagram, arrival).unwrap();
        }

        // Next 4 packets sent, but delayed by network queue: arriving at delay ~25ms (25,000 us)
        for i in 4..8 {
            let header = PacketHeader {
                packet_type: PacketType::Video,
                flags: 0,
                session_id: 10,
                sequence: i,
                frame_id: 1,
                pts_us: 0,
                frame_size: 20,
                fragment_index: i as u16,
                fragment_count: 8,
                fec_group_id: 0,
                fec_index: i as u8,
                fec_data_count: 8,
                fec_parity_count: 0,
                payload_len: 20,
                frame_checksum: checksum,
                send_time_us: Some(i * 1_000),
                input_seq: None,
            };
            let datagram = header.encode(&payload).unwrap();
            let arrival = start + Duration::from_micros(u64::from(i * 1_000 + 25_000));
            receiver.ingest_datagram(&datagram, arrival).unwrap();
        }

        let report = receiver.report(start + Duration::from_millis(100));
        assert_eq!(report.received_packets, 8);
        // Delay increased from 5,000 us to 25,000 us -> gradient should be ~20,000 us
        assert_eq!(report.delay_gradient_us, 20_000);

        // Next report should reset to 0
        let next_report = receiver.report(start + Duration::from_millis(200));
        assert_eq!(next_report.delay_gradient_us, 0);
    }

    #[test]
    fn flush_to_pending_keyframe_does_not_request_another_keyframe() {
        let mut reorderer = FrameReorderer::with_grace(Duration::from_millis(5));
        let now = Instant::now();
        assert_eq!(reorderer.push(frame(1, true), now).frames.len(), 1);
        assert_eq!(reorderer.push(frame(4, false), now).frames.len(), 0);
        reorderer.pending.insert(3, frame(3, true));
        let out = reorderer.flush(now + Duration::from_millis(5));
        assert_eq!(
            out.frames
                .iter()
                .map(|item| item.frame_id)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert!(!out.needs_keyframe);
    }

    #[test]
    fn await_keyframe_drops_inter_frames_until_next_idr() {
        let mut reorderer = FrameReorderer::new();
        let now = Instant::now();
        assert_eq!(reorderer.push(frame(1, true), now).frames.len(), 1);

        reorderer.await_keyframe();
        assert_eq!(reorderer.push(frame(2, false), now).frames.len(), 0);

        let resumed = reorderer.push(frame(3, true), now);
        assert_eq!(
            resumed
                .frames
                .iter()
                .map(|item| item.frame_id)
                .collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn unanswered_nacks_disable_udp_nacks_without_killing_udp_input() {
        let token = [0x42u8; 32];
        let nonce = [0x11u8; crate::SESSION_NONCE_LEN];
        let mut receiver =
            Receiver::with_limits_and_session_keys(7, 32, 16 * 1024 * 1024, &token, &nonce)
                .unwrap();
        let nack = crate::control::encode_nack(&crate::NackRequest {
            frame_id: 1,
            pts_us: 0,
            fec_group_id: 0,
            indices: vec![0],
        })
        .unwrap();
        let start = Instant::now();
        for i in 0..UPLINK_GIVE_UP_NACKS {
            assert!(
                receiver
                    .seal_uplink_nack(&nack, start + Duration::from_millis(u64::from(i) * 10))
                    .is_some()
            );
        }
        // Past the give-up window, UDP NACKs stop...
        assert!(
            receiver
                .seal_uplink_nack(&nack, start + UPLINK_GIVE_UP_AFTER + Duration::from_secs(1))
                .is_none()
        );
        // ...but low-latency UDP input continues working!
        assert!(receiver.seal_uplink_input(b"input-payload").is_some());
    }

    #[test]
    fn frame_reorderer_handles_u32_wraparound_and_bounds_pending_queue() {
        let mut reorderer = FrameReorderer::new();
        let now = Instant::now();

        // Start right before u32::MAX wraparound.
        let out = reorderer.push(frame(u32::MAX - 1, true), now);
        assert_eq!(out.frames.len(), 1);
        assert_eq!(out.frames[0].frame_id, u32::MAX - 1);

        // Frame 0 arrives before u32::MAX; must be held (newer across wrap), not dropped.
        let out = reorderer.push(frame(0, false), now);
        assert_eq!(out.frames.len(), 0);

        // Arriving u32::MAX drains both u32::MAX and 0 in order!
        let out = reorderer.push(frame(u32::MAX, false), now);
        assert_eq!(
            out.frames.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![u32::MAX, 0]
        );

        // Overflowing the pending queue past MAX_PENDING_REORDER_FRAMES resets
        // and requests a fresh keyframe rather than growing without bound.
        let mut requested = false;
        for offset in 2u32..=(MAX_PENDING_REORDER_FRAMES as u32 + 5) {
            let res = reorderer.push(frame(offset, false), now);
            if res.needs_keyframe {
                requested = true;
            }
            assert!(reorderer.pending.len() <= MAX_PENDING_REORDER_FRAMES);
        }
        assert!(requested);
    }
}
