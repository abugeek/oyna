use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::audio::{AUDIO_NACK_GROUP, AudioSendState};
use crate::crypto::MediaCipher;
use crate::fragment::{Fragmenter, FrameRef};
use crate::pacer::{Pacer, PacerConfig};
use crate::packet::{PacketHeader, PacketType, frame_checksum};
use crate::receiver::is_frame_older;
use crate::retransmit::RetransmitCache;

use super::command::{Command, FrameData};
use super::queue::{CommandQueue, PopTimeout};
use super::{
    DEFAULT_BURST_BYTES, HEARTBEAT_PAYLOAD_SIZE, KEYFRAME_MIN_PARITY, MIN_PACER_BITRATE_BPS,
    PACING_MULTIPLIER, PARITY_SPREAD, SenderStats,
};

/// Upper bound on queued NACK retransmits so a NACK storm cannot grow memory
/// without bound or starve live video indefinitely.
const MAX_PACED_RETRANSMITS: usize = 512;

struct PacerContext<'a> {
    socket: &'a UdpSocket,
    fragmenter: &'a mut Fragmenter,
    cache: &'a mut RetransmitCache,
    pacer: &'a mut Pacer,
    audio: &'a mut AudioSendState,
    stats: &'a SenderStats,
    session_id: u32,
    datagram_limit: usize,
    cipher: Option<&'a MediaCipher>,
    buffer_pool: &'a Mutex<Vec<Vec<u8>>>,
    crypto_counter: u64,
    started: Instant,
    parity: u8,
    deferred_parity: VecDeque<(Instant, Vec<u8>)>,
    paced_retransmits: VecDeque<Vec<u8>>,
    paced_video: VecDeque<Vec<u8>>,
    pending_paced: Option<(Instant, Vec<u8>, bool)>,
    recent_nacks: VecDeque<(u32, u16, Instant)>,
    /// The last keyframe sent. Nobody needs a repair of anything older.
    keyframe: Option<u32>,
    scratch: Vec<u8>,
}

impl PacerContext<'_> {
    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Frame {
                frame_id,
                pts_us,
                keyframe,
                data,
                input_seq,
            } => {
                if keyframe {
                    self.keyframe = Some(frame_id);
                }
                let boosted = keyframe && self.parity < KEYFRAME_MIN_PARITY;
                if boosted
                    && self
                        .fragmenter
                        .set_parity_shards(KEYFRAME_MIN_PARITY)
                        .is_err()
                {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
                let framed = self.fragmenter.fragment(FrameRef {
                    frame_id,
                    pts_us,
                    keyframe,
                    data: data.as_slice(),
                    input_seq,
                });
                if let FrameData::Owned(mut buf) = data
                    && buf.capacity() <= 4 * 1024 * 1024
                    && let Ok(mut pool) = self.buffer_pool.lock()
                    && pool.len() < 8
                {
                    buf.clear();
                    pool.push(buf);
                }
                if boosted && self.fragmenter.set_parity_shards(self.parity).is_err() {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
                let Ok(packets) = framed else {
                    self.stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                if self.cache.insert_batch(&packets).is_err() {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
                let parity_due = Instant::now() + PARITY_SPREAD;
                for packet in packets {
                    if is_parity(&packet) {
                        self.deferred_parity.push_back((parity_due, packet));
                    } else {
                        self.paced_video.push_back(packet);
                    }
                }
                self.stats.frames_sent.fetch_add(1, Ordering::Relaxed);
            }
            Command::Audio {
                pts_us,
                format,
                data,
            } => match self.audio.next_datagram(
                self.session_id,
                self.datagram_limit,
                format,
                pts_us,
                &data,
            ) {
                Ok(packet) => {
                    // Count before sending so a reader that has seen the
                    // datagram also sees the counter.
                    self.stats.audio_sent.fetch_add(1, Ordering::Relaxed);
                    send_once(
                        self.socket,
                        &packet,
                        self.stats,
                        self.session_id,
                        self.cipher,
                        &mut self.crypto_counter,
                        &mut self.scratch,
                    );
                }
                Err(_) => {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
            },
            Command::SetAudioRedundancy(frames) => {
                self.audio.set_redundancy(usize::from(frames));
            }
            Command::InputAck(highest) => {
                let payload = highest.to_be_bytes();
                let header = PacketHeader {
                    packet_type: PacketType::InputAck,
                    flags: 0,
                    session_id: self.session_id,
                    sequence: highest,
                    frame_id: 0,
                    pts_us: 0,
                    frame_size: 0,
                    fragment_index: 0,
                    fragment_count: 0,
                    fec_group_id: 0,
                    fec_index: 0,
                    fec_data_count: 0,
                    fec_parity_count: 0,
                    payload_len: 4,
                    frame_checksum: frame_checksum(&payload),
                    send_time_us: None,
                    input_seq: None,
                };
                if let Ok(packet) = header.encode(&payload) {
                    self.stats.input_acks_sent.fetch_add(1, Ordering::Relaxed);
                    send_once(
                        self.socket,
                        &packet,
                        self.stats,
                        self.session_id,
                        self.cipher,
                        &mut self.crypto_counter,
                        &mut self.scratch,
                    );
                } else {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            Command::Rumble(payload) => {
                let header = PacketHeader {
                    packet_type: PacketType::Rumble,
                    flags: 0,
                    session_id: self.session_id,
                    sequence: 0,
                    frame_id: 0,
                    pts_us: 0,
                    frame_size: 0,
                    fragment_index: 0,
                    fragment_count: 0,
                    fec_group_id: 0,
                    fec_index: 0,
                    fec_data_count: 0,
                    fec_parity_count: 0,
                    payload_len: u16::try_from(payload.len()).unwrap_or(u16::MAX),
                    frame_checksum: frame_checksum(&payload),
                    send_time_us: None,
                    input_seq: None,
                };
                if let Ok(packet) = header.encode(&payload) {
                    self.stats.rumble_sent.fetch_add(1, Ordering::Relaxed);
                    send_once(
                        self.socket,
                        &packet,
                        self.stats,
                        self.session_id,
                        self.cipher,
                        &mut self.crypto_counter,
                        &mut self.scratch,
                    );
                } else {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            Command::Nack(request) if request.fec_group_id == AUDIO_NACK_GROUP => {
                for packet in self.audio.retransmit(&request) {
                    // Count before sending so a reader that has seen the
                    // datagram also sees the counter.
                    self.stats.audio_retransmits.fetch_add(1, Ordering::Relaxed);
                    send_once(
                        self.socket,
                        &packet,
                        self.stats,
                        self.session_id,
                        self.cipher,
                        &mut self.crypto_counter,
                        &mut self.scratch,
                    );
                }
            }
            Command::Nack(request) => {
                if self
                    .keyframe
                    .is_some_and(|keyframe| is_frame_older(request.frame_id, keyframe))
                {
                    return;
                }
                let now = Instant::now();
                while self.recent_nacks.front().is_some_and(|(_, _, at)| {
                    now.saturating_duration_since(*at) >= Duration::from_millis(10)
                }) {
                    self.recent_nacks.pop_front();
                }
                let key = (request.frame_id, request.fec_group_id);
                if self
                    .recent_nacks
                    .iter()
                    .any(|(fid, gid, _)| (*fid, *gid) == key)
                {
                    return;
                }
                if self.recent_nacks.len() >= 32 {
                    self.recent_nacks.pop_front();
                }
                self.recent_nacks
                    .push_back((request.frame_id, request.fec_group_id, now));
                for packet in self.cache.retransmit(&request) {
                    if self.paced_retransmits.len() >= MAX_PACED_RETRANSMITS {
                        self.stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    self.paced_retransmits.push_back(packet);
                }
            }
            Command::SetBitrate(bitrate) => {
                if let Ok(config) = PacerConfig::new(
                    bitrate.max(MIN_PACER_BITRATE_BPS),
                    PACING_MULTIPLIER,
                    DEFAULT_BURST_BYTES,
                ) && let Ok(next) = Pacer::new(config)
                {
                    *self.pacer = next;
                }
            }
            Command::SetParity(shards) => {
                if self.fragmenter.set_parity_shards(shards).is_ok() {
                    self.parity = shards;
                }
            }
            Command::SetDelayGradient(enabled) => {
                self.fragmenter.enable_send_time(enabled);
            }
        }
    }

    /// Drops the repairs of older frames when a new keyframe waits for them and
    /// nothing else. On a bad link they would hold it up for ever, because the
    /// receiver keeps asking for more.
    fn make_way_for_a_keyframe(&mut self, queue: &CommandQueue) {
        let repairing = matches!(self.pending_paced, Some((_, _, true)))
            || (self.pending_paced.is_none() && !self.paced_retransmits.is_empty());
        if repairing && self.paced_video.is_empty() && queue.keyframe_waits() {
            self.pending_paced = None;
            self.paced_retransmits.clear();
            self.deferred_parity.clear();
        }
    }

    fn drain_paced(&mut self, queue: &CommandQueue) {
        loop {
            while let Some(command) = queue.try_pop_control() {
                self.handle_command(command);
            }
            let now = Instant::now();
            while self
                .deferred_parity
                .front()
                .is_some_and(|(due, _)| *due <= now)
            {
                if let Some((_, packet)) = self.deferred_parity.pop_front() {
                    self.paced_video.push_back(packet);
                }
            }
            if let Some((due, _, _)) = &self.pending_paced {
                if now < *due {
                    break;
                }
                if let Some((_, packet, retransmit)) = self.pending_paced.take() {
                    transmit_paced_packet(
                        self.socket,
                        &packet,
                        self.stats,
                        retransmit,
                        self.session_id,
                        self.cipher,
                        &mut self.crypto_counter,
                        self.started,
                        &mut self.scratch,
                    );
                }
                continue;
            }
            let next = if let Some(packet) = self.paced_retransmits.pop_front() {
                Some((packet, true))
            } else {
                self.paced_video.pop_front().map(|packet| (packet, false))
            };
            let Some((packet, retransmit)) = next else {
                break;
            };
            let raw_len = packet.len()
                + if self.cipher.is_some() {
                    crate::crypto::AUTH_OVERHEAD
                } else {
                    0
                };
            let bytes = u32::try_from(raw_len).unwrap_or(u32::MAX);
            let delay = self.pacer.schedule(now, bytes);
            if delay.is_zero() {
                transmit_paced_packet(
                    self.socket,
                    &packet,
                    self.stats,
                    retransmit,
                    self.session_id,
                    self.cipher,
                    &mut self.crypto_counter,
                    self.started,
                    &mut self.scratch,
                );
            } else {
                self.pending_paced = Some((now + delay, packet, retransmit));
                break;
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub(super) fn sender_loop(
    queue: &CommandQueue,
    socket: &UdpSocket,
    fragmenter: &mut Fragmenter,
    cache: &mut RetransmitCache,
    pacer: &mut Pacer,
    audio: &mut AudioSendState,
    stats: &SenderStats,
    session_id: u32,
    datagram_limit: usize,
    heartbeat_interval: Duration,
    cipher: Option<&MediaCipher>,
    buffer_pool: &Mutex<Vec<Vec<u8>>>,
) {
    let _timer_guard = crate::HighResTimerGuard::acquire();
    let started = Instant::now();
    let mut next_heartbeat = started;
    let parity = fragmenter.parity_shards();
    let mut ctx = PacerContext {
        socket,
        fragmenter,
        cache,
        pacer,
        audio,
        stats,
        session_id,
        datagram_limit,
        cipher,
        buffer_pool,
        crypto_counter: crate::crypto::random_counter_base(),
        started,
        parity,
        deferred_parity: VecDeque::new(),
        paced_retransmits: VecDeque::new(),
        paced_video: VecDeque::new(),
        pending_paced: None,
        recent_nacks: VecDeque::new(),
        keyframe: None,
        scratch: Vec::with_capacity(
            crate::packet::MAX_DATAGRAM_SIZE + crate::crypto::AUTH_OVERHEAD,
        ),
    };

    loop {
        ctx.make_way_for_a_keyframe(queue);
        let allow_frame = ctx.paced_video.is_empty()
            && ctx.paced_retransmits.is_empty()
            && ctx.pending_paced.is_none();
        let mut wakeup = next_heartbeat;
        if let Some((due, _)) = ctx.deferred_parity.front() {
            wakeup = wakeup.min(*due);
        }
        if let Some((due, _, _)) = &ctx.pending_paced {
            wakeup = wakeup.min(*due);
        }
        let wait = wakeup.saturating_duration_since(Instant::now());
        match queue.pop_timeout_with_frames(wait, allow_frame) {
            PopTimeout::Closed => break,
            PopTimeout::Timeout => {}
            PopTimeout::Command(command) => {
                ctx.handle_command(command);
            }
        }

        ctx.drain_paced(queue);

        let now = Instant::now();
        if now >= next_heartbeat {
            let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let packet = heartbeat_packet(session_id, next_heartbeat_sequence(), elapsed_us);
            // Count before sending so a reader that has seen the datagram
            // also sees the counter.
            stats.heartbeats_sent.fetch_add(1, Ordering::Relaxed);
            send_once(
                socket,
                &packet,
                stats,
                session_id,
                cipher,
                &mut ctx.crypto_counter,
                &mut ctx.scratch,
            );
            next_heartbeat = now + heartbeat_interval;
        }
    }
}

fn next_heartbeat_sequence() -> u32 {
    static HEARTBEAT_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    HEARTBEAT_SEQ.fetch_add(1, Ordering::Relaxed)
}

fn is_parity(packet: &[u8]) -> bool {
    packet
        .get(5)
        .is_some_and(|flags| flags & crate::packet::PacketFlags::FEC_PARITY != 0)
}

fn heartbeat_packet(session_id: u32, sequence: u32, elapsed_us: u64) -> Vec<u8> {
    let payload = elapsed_us.to_be_bytes();
    let header = PacketHeader {
        packet_type: PacketType::Ping,
        flags: 0,
        session_id,
        sequence,
        frame_id: 0,
        pts_us: u32::try_from(elapsed_us & u64::from(u32::MAX)).unwrap_or(0),
        frame_size: 0,
        fragment_index: 0,
        fragment_count: 0,
        fec_group_id: 0,
        fec_index: 0,
        fec_data_count: 0,
        fec_parity_count: 0,
        payload_len: u16::try_from(HEARTBEAT_PAYLOAD_SIZE).unwrap_or(0),
        frame_checksum: frame_checksum(&payload),
        send_time_us: None,
        input_seq: None,
    };
    header.encode(&payload).unwrap_or_default()
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn transmit_paced_packet(
    socket: &UdpSocket,
    packet: &[u8],
    stats: &SenderStats,
    retransmit: bool,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
    started: Instant,
    scratch: &mut Vec<u8>,
) {
    let now_us = u32::try_from(started.elapsed().as_micros() & u128::from(u32::MAX)).unwrap_or(0);
    let has_send_time = packet.len() >= crate::packet::EXTENDED_HEADER_SIZE
        && packet
            .get(5)
            .is_some_and(|flags| flags & crate::packet::PacketFlags::SEND_TIME != 0);
    let wire: &[u8] = if let Some(cipher) = cipher {
        if cipher
            .seal_into(
                session_id,
                *crypto_counter,
                packet,
                has_send_time.then_some(now_us),
                scratch,
            )
            .is_err()
        {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
            return;
        }
        *crypto_counter = (*crypto_counter).wrapping_add(1);
        scratch.as_slice()
    } else if has_send_time {
        scratch.clear();
        scratch.extend_from_slice(packet);
        if let Some(target) = scratch.get_mut(44..48) {
            target.copy_from_slice(&now_us.to_be_bytes());
        }
        scratch.as_slice()
    } else {
        packet
    };
    if super::dev_loss::should_drop() {
        return;
    }
    match socket.send(wire) {
        Ok(sent) => {
            stats.packets_sent.fetch_add(1, Ordering::Relaxed);
            stats
                .bytes_sent
                .fetch_add(u64::try_from(sent).unwrap_or(u64::MAX), Ordering::Relaxed);
            if retransmit {
                stats.retransmits.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(err) => {
            if stats.send_errors.fetch_add(1, Ordering::Relaxed) == 0 {
                tracing::warn!(error = %err, "OYN2 UDP packet send failed");
            }
        }
    }
}

fn send_once(
    socket: &UdpSocket,
    packet: &[u8],
    stats: &SenderStats,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
    scratch: &mut Vec<u8>,
) {
    let wire: &[u8] = if let Some(cipher) = cipher {
        if let Err(err) = cipher.seal_into(session_id, *crypto_counter, packet, None, scratch) {
            if stats.send_errors.fetch_add(1, Ordering::Relaxed) == 0 {
                tracing::warn!(error = %err, "OYN2 UDP packet encryption failed");
            }
            return;
        }
        *crypto_counter = (*crypto_counter).wrapping_add(1);
        scratch.as_slice()
    } else {
        packet
    };
    if super::dev_loss::should_drop() {
        return;
    }
    if let Err(err) = socket.send(wire)
        && stats.send_errors.fetch_add(1, Ordering::Relaxed) == 0
    {
        tracing::warn!(error = %err, "OYN2 UDP packet send failed");
    }
}
