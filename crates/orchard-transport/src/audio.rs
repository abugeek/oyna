//! Opus audio over OPV2.
//!
//! Audio does not use the video fragmenter or Reed-Solomon groups: a 20 ms
//! Opus frame is a few hundred bytes and always fits in one datagram. Each
//! [`PacketType::Audio`] datagram carries the newest frame and, optionally,
//! copies of the frames just before it, so an isolated loss is repaired by the
//! next datagram without a round trip. Longer bursts (a phone radio that is
//! away for 200 ms during Bluetooth coexistence) are repaired by NACK: the
//! receiver names the missing audio sequence numbers in an ordinary OPV1 NACK
//! whose `fec_group_id` is [`AUDIO_NACK_GROUP`], and the sender resends them
//! from a short history.
//!
//! The datagram header reuses the OPV2 fields as follows: `frame_id` is the
//! audio sequence number of the newest frame, `pts_us` its low 32 PTS bits,
//! `frame_size` the payload length, `frame_checksum` the FNV-1a checksum of the
//! payload. Payload layout (big-endian):
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 1 | encoding, `2` = Opus |
//! | 1 | 1 | channels (1 or 2) |
//! | 2 | 1 | frame count `n` (1-4), newest first |
//! | 3 | 1 | reserved, zero |
//! | 4 | 4 | sample rate |
//! | 8 | 4 | frame duration in microseconds |
//! | 12 | 8 | PTS of the newest frame in microseconds |
//! | 20 | ... | `n` x (`u16` length, Opus packet) |
//!
//! Frame `i` has sequence `frame_id - i` and PTS `pts - i * duration`.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::nack::NackRequest;
use crate::packet::{PacketHeader, PacketType, frame_checksum};

/// OPV1 audio encoding byte for interleaved signed 16-bit little-endian PCM.
pub const AUDIO_ENCODING_PCM: u8 = 1;
/// OPV1/OPV2 audio encoding byte for Opus.
pub const AUDIO_ENCODING_OPUS: u8 = 2;
/// `fec_group_id` that marks a NACK as a request for audio sequence numbers.
///
/// `frame_id` is the first missing sequence and each index is an offset from
/// it. Senders without audio look up a video group that never exists and send
/// nothing, so the marker is harmless to them.
pub const AUDIO_NACK_GROUP: u16 = 0xFFFE;
/// Upper bound on frames carried by one audio datagram.
pub const MAX_AUDIO_FRAMES_PER_DATAGRAM: usize = 4;
/// Opus never produces a packet larger than this (RFC 6716, section 3.4).
pub const MAX_AUDIO_FRAME_BYTES: usize = 1275;
/// Fixed audio payload prefix before the per-frame entries.
pub const AUDIO_PAYLOAD_PREFIX: usize = 20;

const SAMPLE_RATES: [u32; 5] = [8_000, 12_000, 16_000, 24_000, 48_000];

/// One encoded audio frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFrame {
    /// Audio sequence number, consecutive per 20 ms frame.
    pub sequence: u32,
    /// Presentation time in microseconds on the video timeline.
    pub pts_us: u64,
    /// One Opus packet.
    pub data: Vec<u8>,
}

/// The decoded payload of one audio datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDatagram {
    /// Encoding byte; only [`AUDIO_ENCODING_OPUS`] is accepted.
    pub encoding: u8,
    /// Channel count.
    pub channels: u8,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Duration of each frame.
    pub frame_duration_us: u32,
    /// Frames, newest first.
    pub frames: Vec<AudioFrame>,
}

impl AudioDatagram {
    /// Encodes the payload. `frames` must be newest first and consecutive.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid format, an empty or oversized frame,
    /// non-consecutive frames, or too many frames.
    pub fn encode_payload(&self) -> Result<Vec<u8>, AudioError> {
        self.validate_format()?;
        let newest = self.frames.first().ok_or(AudioError::NoFrames)?;
        if self.frames.len() > MAX_AUDIO_FRAMES_PER_DATAGRAM {
            return Err(AudioError::TooManyFrames(self.frames.len()));
        }
        let mut out = Vec::with_capacity(
            AUDIO_PAYLOAD_PREFIX + self.frames.iter().map(|f| 2 + f.data.len()).sum::<usize>(),
        );
        out.push(self.encoding);
        out.push(self.channels);
        out.push(u8::try_from(self.frames.len()).map_err(|_| AudioError::TooManyFrames(0))?);
        out.push(0);
        out.extend_from_slice(&self.sample_rate.to_be_bytes());
        out.extend_from_slice(&self.frame_duration_us.to_be_bytes());
        out.extend_from_slice(&newest.pts_us.to_be_bytes());
        for (offset, frame) in self.frames.iter().enumerate() {
            let offset = u32::try_from(offset).map_err(|_| AudioError::TooManyFrames(offset))?;
            if frame.sequence != newest.sequence.wrapping_sub(offset) {
                return Err(AudioError::NotConsecutive);
            }
            if frame.data.is_empty() || frame.data.len() > MAX_AUDIO_FRAME_BYTES {
                return Err(AudioError::FrameSize(frame.data.len()));
            }
            let length = u16::try_from(frame.data.len())
                .map_err(|_| AudioError::FrameSize(frame.data.len()))?;
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(&frame.data);
        }
        Ok(out)
    }

    /// Decodes a payload whose newest frame has sequence `newest_sequence`.
    ///
    /// # Errors
    ///
    /// Returns an error for a truncated or inconsistent payload.
    pub fn decode_payload(newest_sequence: u32, payload: &[u8]) -> Result<Self, AudioError> {
        if payload.len() < AUDIO_PAYLOAD_PREFIX {
            return Err(AudioError::Truncated);
        }
        let prefix: &[u8; AUDIO_PAYLOAD_PREFIX] = payload
            .get(..AUDIO_PAYLOAD_PREFIX)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(AudioError::Truncated)?;
        let encoding = prefix[0];
        let channels = prefix[1];
        let count = usize::from(prefix[2]);
        let sample_rate = u32::from_be_bytes(prefix[4..8].try_into().unwrap_or_default());
        let frame_duration_us = u32::from_be_bytes(prefix[8..12].try_into().unwrap_or_default());
        let mut pts = [0u8; 8];
        pts.copy_from_slice(&prefix[12..20]);
        let newest_pts = u64::from_be_bytes(pts);
        let mut datagram = Self {
            encoding,
            channels,
            sample_rate,
            frame_duration_us,
            frames: Vec::with_capacity(count),
        };
        datagram.validate_format()?;
        if count == 0 {
            return Err(AudioError::NoFrames);
        }
        if count > MAX_AUDIO_FRAMES_PER_DATAGRAM {
            return Err(AudioError::TooManyFrames(count));
        }
        let mut cursor = AUDIO_PAYLOAD_PREFIX;
        for offset in 0..count {
            let header: [u8; 2] = payload
                .get(cursor..cursor + 2)
                .ok_or(AudioError::Truncated)?
                .try_into()
                .map_err(|_| AudioError::Truncated)?;
            let length = usize::from(u16::from_be_bytes(header));
            if length == 0 || length > MAX_AUDIO_FRAME_BYTES {
                return Err(AudioError::FrameSize(length));
            }
            cursor += 2;
            let data = payload
                .get(cursor..cursor + length)
                .ok_or(AudioError::Truncated)?;
            cursor += length;
            let step = u32::try_from(offset).map_err(|_| AudioError::TooManyFrames(count))?;
            datagram.frames.push(AudioFrame {
                sequence: newest_sequence.wrapping_sub(step),
                pts_us: newest_pts.saturating_sub(u64::from(frame_duration_us) * u64::from(step)),
                data: data.to_vec(),
            });
        }
        if cursor != payload.len() {
            return Err(AudioError::TrailingBytes(payload.len() - cursor));
        }
        Ok(datagram)
    }

    /// Builds a complete plaintext OPV2 datagram.
    ///
    /// # Errors
    ///
    /// Returns an error when the payload is invalid or exceeds the 16-bit
    /// payload length.
    pub fn encode_datagram(&self, session_id: u32) -> Result<Vec<u8>, AudioError> {
        let payload = self.encode_payload()?;
        let newest = self.frames.first().ok_or(AudioError::NoFrames)?;
        let payload_len =
            u16::try_from(payload.len()).map_err(|_| AudioError::FrameSize(payload.len()))?;
        let header = PacketHeader {
            packet_type: PacketType::Audio,
            flags: 0,
            session_id,
            sequence: newest.sequence,
            frame_id: newest.sequence,
            pts_us: u32::try_from(newest.pts_us & u64::from(u32::MAX)).unwrap_or(0),
            frame_size: u32::from(payload_len),
            fragment_index: 0,
            fragment_count: 1,
            fec_group_id: 0,
            fec_index: 0,
            fec_data_count: 0,
            fec_parity_count: 0,
            payload_len,
            frame_checksum: frame_checksum(&payload),
        };
        header
            .encode(&payload)
            .map_err(|_| AudioError::FrameSize(payload.len()))
    }

    /// Parses an already authenticated (or plaintext) audio datagram body.
    ///
    /// # Errors
    ///
    /// Returns an error when the header is not an audio packet, the checksum
    /// does not match, or the payload is malformed.
    pub fn from_packet(header: &PacketHeader, payload: &[u8]) -> Result<Self, AudioError> {
        if header.packet_type != PacketType::Audio {
            return Err(AudioError::NotAudio);
        }
        if frame_checksum(payload) != header.frame_checksum {
            return Err(AudioError::Checksum);
        }
        Self::decode_payload(header.frame_id, payload)
    }

    fn validate_format(&self) -> Result<(), AudioError> {
        if self.encoding != AUDIO_ENCODING_OPUS {
            return Err(AudioError::Encoding(self.encoding));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(AudioError::Channels(self.channels));
        }
        if !SAMPLE_RATES.contains(&self.sample_rate) {
            return Err(AudioError::SampleRate(self.sample_rate));
        }
        if !(2_500..=120_000).contains(&self.frame_duration_us) {
            return Err(AudioError::Duration(self.frame_duration_us));
        }
        Ok(())
    }
}

/// Audio framing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AudioError {
    #[error("not an audio packet")]
    NotAudio,
    #[error("audio payload is truncated")]
    Truncated,
    #[error("audio payload has {0} trailing bytes")]
    TrailingBytes(usize),
    #[error("audio payload checksum mismatch")]
    Checksum,
    #[error("unsupported audio encoding {0}")]
    Encoding(u8),
    #[error("unsupported channel count {0}")]
    Channels(u8),
    #[error("unsupported sample rate {0}")]
    SampleRate(u32),
    #[error("unsupported frame duration {0} us")]
    Duration(u32),
    #[error("audio datagram carries no frames")]
    NoFrames,
    #[error("audio datagram carries too many frames ({0})")]
    TooManyFrames(usize),
    #[error("audio frame size {0} is invalid")]
    FrameSize(usize),
    #[error("audio frames are not consecutive")]
    NotConsecutive,
}

/// Sender-side audio state: sequence numbering, redundancy history, and the
/// short retransmission cache.
#[derive(Debug)]
pub struct AudioSendState {
    next_sequence: u32,
    redundancy: usize,
    history: VecDeque<AudioFrame>,
    cache: VecDeque<(u32, Vec<u8>)>,
    cache_frames: usize,
}

impl AudioSendState {
    /// Creates a state that keeps `cache_frames` datagrams for repair.
    #[must_use]
    pub fn new(cache_frames: usize) -> Self {
        Self {
            next_sequence: 0,
            redundancy: 0,
            history: VecDeque::new(),
            cache: VecDeque::new(),
            cache_frames: cache_frames.max(1),
        }
    }

    /// Number of previous frames copied into each datagram (0-3).
    pub fn set_redundancy(&mut self, frames: usize) {
        self.redundancy = frames.min(MAX_AUDIO_FRAMES_PER_DATAGRAM - 1);
    }

    /// Assigns the next sequence number to `data` and returns the plaintext
    /// datagram. Redundant copies are dropped, oldest first, when the datagram
    /// would not fit in `max_datagram`.
    ///
    /// # Errors
    ///
    /// Returns an error when the frame itself is invalid or does not fit.
    pub fn next_datagram(
        &mut self,
        session_id: u32,
        max_datagram: usize,
        format: AudioFormat,
        pts_us: u64,
        data: &[u8],
    ) -> Result<Vec<u8>, AudioError> {
        let frame = AudioFrame {
            sequence: self.next_sequence,
            pts_us,
            data: data.to_vec(),
        };
        let mut frames = vec![frame.clone()];
        frames.extend(self.history.iter().rev().take(self.redundancy).cloned());
        // History is only valid redundancy when it is consecutive with the
        // new frame; a capture restart or encoder hiccup breaks the chain.
        let mut consecutive = 1;
        while consecutive < frames.len()
            && frames.get(consecutive).is_some_and(|candidate| {
                candidate.sequence
                    == frame
                        .sequence
                        .wrapping_sub(u32::try_from(consecutive).unwrap_or(u32::MAX))
            })
        {
            consecutive += 1;
        }
        frames.truncate(consecutive);
        let datagram = loop {
            let candidate = AudioDatagram {
                encoding: AUDIO_ENCODING_OPUS,
                channels: format.channels,
                sample_rate: format.sample_rate,
                frame_duration_us: format.frame_duration_us,
                frames: frames.clone(),
            }
            .encode_datagram(session_id)?;
            if candidate.len() <= max_datagram {
                break candidate;
            }
            if frames.len() == 1 {
                return Err(AudioError::FrameSize(data.len()));
            }
            frames.pop();
        };
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.history.push_back(frame.clone());
        while self.history.len() > MAX_AUDIO_FRAMES_PER_DATAGRAM {
            self.history.pop_front();
        }
        // Repairs resend only the frame that was asked for, so cache the
        // single-frame form; it is also the smallest.
        let single = AudioDatagram {
            encoding: AUDIO_ENCODING_OPUS,
            channels: format.channels,
            sample_rate: format.sample_rate,
            frame_duration_us: format.frame_duration_us,
            frames: vec![frame.clone()],
        }
        .encode_datagram(session_id)?;
        self.cache.push_back((frame.sequence, single));
        while self.cache.len() > self.cache_frames {
            self.cache.pop_front();
        }
        Ok(datagram)
    }

    /// Returns cached datagrams named by an audio NACK, marked as
    /// retransmissions. Unknown or expired sequences are skipped.
    #[must_use]
    pub fn retransmit(&self, request: &NackRequest) -> Vec<Vec<u8>> {
        if request.fec_group_id != AUDIO_NACK_GROUP {
            return Vec::new();
        }
        let mut out = Vec::new();
        for offset in &request.indices {
            let sequence = request.frame_id.wrapping_add(u32::from(*offset));
            if let Some((_, datagram)) = self.cache.iter().find(|(seq, _)| *seq == sequence) {
                let mut copy = datagram.clone();
                if let Some(flags) = copy.get_mut(5) {
                    *flags |= crate::packet::PacketFlags::RETRANSMIT;
                }
                out.push(copy);
            }
        }
        out
    }
}

/// Encoded audio stream format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u8,
    pub frame_duration_us: u32,
}

/// Receiver-side audio buffer timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioJitterConfig {
    /// How long a newly noticed gap waits for reordering or redundancy before
    /// the first NACK.
    pub nack_grace: Duration,
    /// Lower bound between NACKs for the same sequence.
    pub min_retry: Duration,
    /// Upper bound between NACKs for the same sequence.
    pub max_retry: Duration,
    /// NACKs per missing sequence.
    pub max_nacks: u8,
    /// How long a missing frame may hold back its successors before it is
    /// declared lost and skipped. It must cover a radio outage plus a repair
    /// round trip, but stay below the player's late-drop threshold.
    pub max_hold: Duration,
    /// Gaps longer than this many frames are skipped instead of repaired.
    pub max_gap: u32,
}

impl Default for AudioJitterConfig {
    fn default() -> Self {
        Self {
            nack_grace: Duration::from_millis(20),
            min_retry: Duration::from_millis(30),
            max_retry: Duration::from_millis(60),
            max_nacks: 5,
            max_hold: Duration::from_millis(60),
            max_gap: 64,
        }
    }
}

/// A frame released in sequence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasedAudio {
    /// The frame.
    pub frame: AudioFrame,
    /// Frames declared lost immediately before this one.
    pub lost_before: u32,
}

/// Cumulative receiver audio counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioJitterStats {
    /// Unique frames accepted.
    pub received: u64,
    /// Copies of frames already held or released (redundancy, repairs).
    pub duplicates: u64,
    /// Frames that arrived after they were declared lost or skipped.
    pub late: u64,
    /// Frames that arrived after being NACKed.
    pub recovered: u64,
    /// Frames declared lost.
    pub lost: u64,
    /// NACK messages produced.
    pub nacks: u64,
}

#[derive(Debug, Clone, Copy)]
struct Missing {
    noticed: Instant,
    last_nack: Option<Instant>,
    first_nack: Option<Instant>,
    nacks: u8,
}

/// Restores audio sequence order, asks for repairs, and declares frames lost
/// when a repair cannot arrive in time.
///
/// Frames are released as soon as their predecessor is present, so a clean
/// link adds no delay. A gap holds later frames for at most
/// [`AudioJitterConfig::max_hold`], the same head-of-line behaviour TCP audio
/// had but bounded, and only when something was actually lost.
#[derive(Debug)]
pub struct AudioJitter {
    config: AudioJitterConfig,
    next: Option<i64>,
    highest: Option<(u32, i64)>,
    pending: BTreeMap<i64, AudioFrame>,
    missing: BTreeMap<i64, Missing>,
    lost_before_next: u32,
    srtt: Option<Duration>,
    stats: AudioJitterStats,
}

impl Default for AudioJitter {
    fn default() -> Self {
        Self::new(AudioJitterConfig::default())
    }
}

impl AudioJitter {
    /// Creates an empty buffer.
    #[must_use]
    pub fn new(config: AudioJitterConfig) -> Self {
        Self {
            config,
            next: None,
            highest: None,
            pending: BTreeMap::new(),
            missing: BTreeMap::new(),
            lost_before_next: 0,
            srtt: None,
            stats: AudioJitterStats::default(),
        }
    }

    /// Cumulative counters.
    #[must_use]
    pub const fn stats(&self) -> AudioJitterStats {
        self.stats
    }

    /// Smoothed NACK-to-repair time, once measured.
    #[must_use]
    pub const fn srtt(&self) -> Option<Duration> {
        self.srtt
    }

    fn extend(&mut self, sequence: u32) -> i64 {
        match self.highest {
            None => {
                let ext = i64::from(sequence);
                self.highest = Some((sequence, ext));
                ext
            }
            Some((raw, ext)) => {
                let delta = i64::from(sequence.wrapping_sub(raw).cast_signed());
                let value = ext + delta;
                if delta > 0 {
                    self.highest = Some((sequence, value));
                }
                value
            }
        }
    }

    fn reset_to(&mut self, ext: i64) {
        self.pending.clear();
        self.missing.clear();
        self.next = Some(ext);
        self.lost_before_next = 0;
    }

    /// Inserts every frame of one datagram.
    pub fn push(&mut self, frames: &[AudioFrame], now: Instant) {
        // Oldest first, so a redundant copy fills a gap before the newest
        // frame is checked against it.
        for frame in frames.iter().rev() {
            self.push_frame(frame, now);
        }
    }

    fn push_frame(&mut self, frame: &AudioFrame, now: Instant) {
        let previous_high = self.highest.map(|(_, ext)| ext);
        let ext = self.extend(frame.sequence);
        let Some(next) = self.next else {
            self.next = Some(ext);
            self.pending.insert(ext, frame.clone());
            self.stats.received += 1;
            return;
        };
        let gap_limit = i64::from(self.config.max_gap);
        if ext < next - 4 * gap_limit || ext > next + 4 * gap_limit {
            // The sender restarted its numbering (display switch) or the
            // stream was idle for a long time. Start over at this frame.
            self.highest = Some((frame.sequence, ext));
            self.reset_to(ext);
            self.pending.insert(ext, frame.clone());
            self.stats.received += 1;
            return;
        }
        if ext < next {
            self.stats.late += 1;
            return;
        }
        if self.pending.contains_key(&ext) {
            self.stats.duplicates += 1;
            return;
        }
        if let Some(missing) = self.missing.remove(&ext)
            && let Some(first) = missing.first_nack
        {
            self.stats.recovered += 1;
            let sample = now.saturating_duration_since(first);
            self.srtt = Some(match self.srtt {
                None => sample,
                Some(current) => (current * 7 + sample) / 8,
            });
        }
        // Everything between the previous high-water mark and this frame
        // has now been skipped over by the sender.
        if let Some(high) = previous_high {
            let start = (high + 1).max(next);
            if ext > start {
                if ext - start > gap_limit {
                    // Too long to repair: declare it lost now.
                    let lost = ext - start;
                    for key in start..ext {
                        self.missing.remove(&key);
                    }
                    let held: Vec<i64> = self.pending.keys().copied().collect();
                    if held.is_empty() && start == next {
                        self.lost_before_next = self
                            .lost_before_next
                            .saturating_add(u32::try_from(lost).unwrap_or(u32::MAX));
                        self.stats.lost += u64::try_from(lost).unwrap_or(0);
                        self.next = Some(ext);
                    } else {
                        // Keep order: mark the range missing with an expired
                        // timer so `pop` skips it right after the held frames.
                        let expired = now.checked_sub(self.config.max_hold).unwrap_or(now);
                        for key in start..ext {
                            self.missing.insert(
                                key,
                                Missing {
                                    noticed: expired,
                                    last_nack: Some(expired),
                                    first_nack: None,
                                    nacks: self.config.max_nacks,
                                },
                            );
                        }
                    }
                } else {
                    for key in start..ext {
                        self.missing.entry(key).or_insert(Missing {
                            noticed: now,
                            last_nack: None,
                            first_nack: None,
                            nacks: 0,
                        });
                    }
                }
            }
        }
        self.pending.insert(ext, frame.clone());
        self.stats.received += 1;
    }

    /// Releases every frame that is ready, in sequence order. A frame whose
    /// predecessor has been missing for longer than `max_hold` is released
    /// after declaring the predecessor lost.
    pub fn pop(&mut self, now: Instant) -> Vec<ReleasedAudio> {
        let mut out = Vec::new();
        while let Some(next) = self.next {
            if let Some(frame) = self.pending.remove(&next) {
                out.push(ReleasedAudio {
                    frame,
                    lost_before: std::mem::take(&mut self.lost_before_next),
                });
                self.next = Some(next + 1);
                continue;
            }
            let Some(&first_held) = self.pending.keys().next() else {
                break;
            };
            let expired = self.missing.get(&next).is_none_or(|missing| {
                now.saturating_duration_since(missing.noticed) >= self.config.max_hold
            });
            if !expired {
                break;
            }
            // Skip the expired gap up to the next held frame or the next
            // missing frame that still has time.
            let mut cursor = next;
            while cursor < first_held {
                let still_waiting = self.missing.get(&cursor).is_some_and(|missing| {
                    now.saturating_duration_since(missing.noticed) < self.config.max_hold
                });
                if still_waiting {
                    break;
                }
                self.missing.remove(&cursor);
                self.lost_before_next = self.lost_before_next.saturating_add(1);
                self.stats.lost += 1;
                cursor += 1;
            }
            self.next = Some(cursor);
        }
        if let Some(next) = self.next {
            self.missing.retain(|key, _| *key >= next);
        }
        out
    }

    /// Returns an audio NACK for missing frames that are due, if any.
    pub fn nack(&mut self, now: Instant) -> Option<NackRequest> {
        let retry = self.srtt.map_or(self.config.min_retry, |rtt| {
            (rtt * 3 / 2 + Duration::from_millis(10))
                .clamp(self.config.min_retry, self.config.max_retry)
        });
        let next = self.next?;
        let due: Vec<i64> = self
            .missing
            .iter()
            .filter(|(key, missing)| {
                **key >= next
                    && missing.nacks < self.config.max_nacks
                    && now.saturating_duration_since(missing.noticed) >= self.config.nack_grace
                    && missing
                        .last_nack
                        .is_none_or(|last| now.saturating_duration_since(last) >= retry)
            })
            .map(|(key, _)| *key)
            .collect();
        let first = *due.first()?;
        let mut indices = Vec::new();
        for key in due {
            let Ok(offset) = u8::try_from(key - first) else {
                break;
            };
            indices.push(offset);
            if let Some(missing) = self.missing.get_mut(&key) {
                missing.nacks += 1;
                missing.last_nack = Some(now);
                missing.first_nack.get_or_insert(now);
            }
        }
        self.stats.nacks += 1;
        Some(NackRequest {
            frame_id: u32::try_from(first.rem_euclid(1_i64 << 32)).unwrap_or(0),
            pts_us: 0,
            fec_group_id: AUDIO_NACK_GROUP,
            indices,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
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
    use crate::control::{decode_nack, encode_nack};

    const FORMAT: AudioFormat = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
        frame_duration_us: 20_000,
    };

    fn frame(sequence: u32) -> AudioFrame {
        AudioFrame {
            sequence,
            pts_us: u64::from(sequence) * 20_000,
            data: vec![
                u8::try_from(sequence % 256).unwrap_or(0);
                3 + usize::try_from(sequence % 5).unwrap_or(0)
            ],
        }
    }

    fn sequences(released: &[ReleasedAudio]) -> Vec<u32> {
        released.iter().map(|r| r.frame.sequence).collect()
    }

    #[test]
    fn datagram_round_trips_with_redundant_frames() {
        let datagram = AudioDatagram {
            encoding: AUDIO_ENCODING_OPUS,
            channels: 2,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![frame(9), frame(8)],
        };
        let wire = datagram.encode_datagram(42).unwrap();
        let (header, payload) = PacketHeader::parse(&wire).unwrap();
        assert_eq!(header.packet_type, PacketType::Audio);
        assert_eq!(header.session_id, 42);
        assert_eq!(header.frame_id, 9);
        assert_eq!(payload[0], AUDIO_ENCODING_OPUS);
        assert_eq!(payload[2], 2);
        assert_eq!(
            AudioDatagram::from_packet(&header, payload).unwrap(),
            datagram
        );
    }

    #[test]
    fn rejects_malformed_payloads() {
        let good = AudioDatagram {
            encoding: AUDIO_ENCODING_OPUS,
            channels: 2,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![frame(1)],
        }
        .encode_payload()
        .unwrap();
        assert_eq!(
            AudioDatagram::decode_payload(1, &good[..good.len() - 1]),
            Err(AudioError::Truncated)
        );
        let mut trailing = good.clone();
        trailing.push(0);
        assert_eq!(
            AudioDatagram::decode_payload(1, &trailing),
            Err(AudioError::TrailingBytes(1))
        );
        let mut pcm = good.clone();
        pcm[0] = AUDIO_ENCODING_PCM;
        assert_eq!(
            AudioDatagram::decode_payload(1, &pcm),
            Err(AudioError::Encoding(1))
        );
        let mut zero = good.clone();
        zero[2] = 0;
        assert_eq!(
            AudioDatagram::decode_payload(1, &zero),
            Err(AudioError::NoFrames)
        );
        let mut channels = good;
        channels[1] = 6;
        assert_eq!(
            AudioDatagram::decode_payload(1, &channels),
            Err(AudioError::Channels(6))
        );

        let wire = AudioDatagram {
            encoding: AUDIO_ENCODING_OPUS,
            channels: 1,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![frame(3)],
        }
        .encode_datagram(1)
        .unwrap();
        let mut corrupt = wire.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xFF;
        let (header, payload) = PacketHeader::parse(&corrupt).unwrap();
        assert_eq!(
            AudioDatagram::from_packet(&header, payload),
            Err(AudioError::Checksum)
        );
    }

    #[test]
    fn sender_numbers_frames_adds_redundancy_and_repairs_from_cache() {
        let mut state = AudioSendState::new(8);
        state.set_redundancy(1);
        let mut wires = Vec::new();
        for index in 0..3u64 {
            wires.push(
                state
                    .next_datagram(5, 1200, FORMAT, index * 20_000, &[index as u8; 10])
                    .unwrap(),
            );
        }
        let decoded: Vec<AudioDatagram> = wires
            .iter()
            .map(|wire| {
                let (header, payload) = PacketHeader::parse(wire).unwrap();
                AudioDatagram::from_packet(&header, payload).unwrap()
            })
            .collect();
        assert_eq!(decoded[0].frames.len(), 1, "nothing to repeat yet");
        assert_eq!(
            decoded[2]
                .frames
                .iter()
                .map(|f| f.sequence)
                .collect::<Vec<_>>(),
            vec![2, 1]
        );
        assert_eq!(decoded[2].frames[1].pts_us, 20_000);

        let request = NackRequest {
            frame_id: 0,
            pts_us: 0,
            fec_group_id: AUDIO_NACK_GROUP,
            indices: vec![0, 2, 9],
        };
        let repairs = state.retransmit(&request);
        assert_eq!(repairs.len(), 2, "sequence 9 was never sent");
        let (header, payload) = PacketHeader::parse(&repairs[1]).unwrap();
        assert!(header.is_retransmit());
        let repaired = AudioDatagram::from_packet(&header, payload).unwrap();
        assert_eq!(repaired.frames.len(), 1);
        assert_eq!(repaired.frames[0].sequence, 2);
        // A video NACK never touches the audio cache.
        assert_eq!(state.retransmit(&NackRequest::whole_frame(0, 0)).len(), 0);
    }

    #[test]
    fn sender_drops_redundancy_that_does_not_fit() {
        let mut state = AudioSendState::new(4);
        state.set_redundancy(3);
        state.next_datagram(1, 1200, FORMAT, 0, &[1; 500]).unwrap();
        let wire = state
            .next_datagram(1, 1200, FORMAT, 20_000, &[2; 500])
            .unwrap();
        assert!(wire.len() <= 1200);
        let small = state
            .next_datagram(1, 700, FORMAT, 40_000, &[3; 500])
            .unwrap();
        let (header, payload) = PacketHeader::parse(&small).unwrap();
        assert_eq!(
            AudioDatagram::from_packet(&header, payload)
                .unwrap()
                .frames
                .len(),
            1
        );
        assert!(
            state
                .next_datagram(1, 100, FORMAT, 60_000, &[4; 500])
                .is_err()
        );
    }

    #[test]
    fn jitter_releases_in_order_without_delay_on_a_clean_link() {
        let mut jitter = AudioJitter::default();
        let now = Instant::now();
        for sequence in 10..15 {
            jitter.push(&[frame(sequence)], now);
            assert_eq!(sequences(&jitter.pop(now)), vec![sequence]);
        }
        assert!(jitter.nack(now + Duration::from_secs(1)).is_none());
        assert_eq!(jitter.stats().lost, 0);
    }

    #[test]
    fn redundancy_fills_a_single_loss_without_a_nack() {
        let mut jitter = AudioJitter::default();
        let now = Instant::now();
        jitter.push(&[frame(0)], now);
        jitter.pop(now);
        // Datagram 1 is lost; datagram 2 carries frames 2 and 1.
        jitter.push(&[frame(2), frame(1)], now);
        assert_eq!(sequences(&jitter.pop(now)), vec![1, 2]);
        assert!(jitter.nack(now + Duration::from_millis(100)).is_none());
    }

    #[test]
    fn burst_loss_is_nacked_held_and_repaired() {
        let mut jitter = AudioJitter::default();
        let start = Instant::now();
        jitter.push(&[frame(0)], start);
        jitter.pop(start);
        // A 200 ms radio outage: frames 1-10 lost, 11 arrives afterwards.
        let after = start + Duration::from_millis(220);
        jitter.push(&[frame(11)], after);
        assert!(
            jitter.pop(after).is_empty(),
            "11 waits for its predecessors"
        );
        assert!(jitter.nack(after).is_none(), "grace for reordering first");
        let nack_at = after + Duration::from_millis(30);
        let request = jitter.nack(nack_at).unwrap();
        assert_eq!(request.fec_group_id, AUDIO_NACK_GROUP);
        assert_eq!(request.frame_id, 1);
        assert_eq!(request.indices, (0..10).collect::<Vec<u8>>());
        let wire = encode_nack(&request).unwrap();
        assert_eq!(decode_nack(&wire).unwrap().indices, request.indices);
        assert!(jitter.nack(nack_at).is_none(), "no immediate retry");

        let repaired_at = nack_at + Duration::from_millis(15);
        for sequence in 1..=10 {
            jitter.push(&[frame(sequence)], repaired_at);
        }
        let released = jitter.pop(repaired_at);
        assert_eq!(sequences(&released), (1..=11).collect::<Vec<_>>());
        assert!(released.iter().all(|r| r.lost_before == 0));
        let stats = jitter.stats();
        assert_eq!(stats.recovered, 10);
        assert_eq!(stats.lost, 0);
        assert_eq!(jitter.srtt(), Some(Duration::from_millis(15)));
    }

    #[test]
    fn unrepaired_frames_are_declared_lost_after_the_hold() {
        let config = AudioJitterConfig::default();
        let mut jitter = AudioJitter::new(config);
        let start = Instant::now();
        jitter.push(&[frame(0)], start);
        jitter.pop(start);
        jitter.push(&[frame(3)], start);
        jitter.push(&[frame(4)], start);
        assert_eq!(
            sequences(&jitter.pop(start + config.max_hold / 2)),
            Vec::<u32>::new()
        );
        // Retries continue until the budget is spent.
        let mut nacks = 0;
        let mut at = start;
        while at < start + config.max_hold {
            if jitter.nack(at).is_some() {
                nacks += 1;
            }
            at += Duration::from_millis(5);
        }
        assert!((2..=config.max_nacks).contains(&nacks), "{nacks} NACKs");
        let released = jitter.pop(start + config.max_hold);
        assert_eq!(sequences(&released), vec![3, 4]);
        assert_eq!(released[0].lost_before, 2);
        assert_eq!(released[1].lost_before, 0);
        assert_eq!(jitter.stats().lost, 2);
        // A repair that arrives after the hold is stale.
        jitter.push(&[frame(1)], start + config.max_hold);
        assert_eq!(jitter.stats().late, 1);
        assert_eq!(
            sequences(&jitter.pop(start + config.max_hold)),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn duplicates_and_repeats_are_counted_once() {
        let mut jitter = AudioJitter::default();
        let now = Instant::now();
        jitter.push(&[frame(1), frame(0)], now);
        jitter.push(&[frame(2), frame(1)], now);
        assert_eq!(sequences(&jitter.pop(now)), vec![0, 1, 2]);
        jitter.push(&[frame(2)], now);
        let stats = jitter.stats();
        assert_eq!(stats.received, 3);
        assert_eq!(stats.duplicates, 1, "redundant copy of held frame 1");
        assert_eq!(stats.late, 1, "frame 2 after its release");
    }

    #[test]
    fn sequence_wrap_and_sender_restart_resynchronise() {
        let mut jitter = AudioJitter::default();
        let now = Instant::now();
        for sequence in [u32::MAX - 1, u32::MAX, 0, 1] {
            jitter.push(&[frame(sequence)], now);
        }
        assert_eq!(
            sequences(&jitter.pop(now)),
            vec![u32::MAX - 1, u32::MAX, 0, 1]
        );
        // A display switch restarts numbering far away.
        jitter.push(&[frame(5_000)], now);
        assert_eq!(sequences(&jitter.pop(now)), vec![5_000]);
        assert_eq!(jitter.stats().lost, 0);
    }

    #[test]
    fn a_gap_longer_than_the_repair_window_is_skipped_at_once() {
        let mut jitter = AudioJitter::default();
        let now = Instant::now();
        jitter.push(&[frame(0)], now);
        jitter.pop(now);
        jitter.push(&[frame(100)], now);
        let released = jitter.pop(now);
        assert_eq!(sequences(&released), vec![100]);
        assert_eq!(released[0].lost_before, 99);
        assert!(jitter.nack(now + Duration::from_secs(1)).is_none());
    }
}
