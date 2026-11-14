use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::{AUDIO_NACK_GROUP, AudioSendState};
use crate::crypto::MediaCipher;
use crate::fragment::{Fragmenter, FrameRef};
use crate::pacer::{Pacer, PacerConfig};
use crate::packet::{PacketHeader, PacketType, frame_checksum};
use crate::retransmit::RetransmitCache;

use super::command::Command;
use super::queue::{CommandQueue, PopTimeout};
use super::{
    DEFAULT_BURST_BYTES, HEARTBEAT_PAYLOAD_SIZE, KEYFRAME_MIN_PARITY, PACING_MULTIPLIER,
    PARITY_SPREAD, SenderStats,
};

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
) {
    let mut crypto_counter = crate::crypto::random_counter_base();
    let mut heartbeat_sequence = 0u32;
    let started = Instant::now();
    let mut next_heartbeat = started;
    let mut deferred_parity: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    let mut recent_nacks: VecDeque<(u32, u16, Instant)> = VecDeque::new();
    let mut parity = fragmenter.parity_shards();
    loop {
        let now = Instant::now();
        let mut wakeup = next_heartbeat;
        if let Some((due, _)) = deferred_parity.front() {
            wakeup = wakeup.min(*due);
        }
        let wait = wakeup.saturating_duration_since(now);
        match queue.pop_timeout(wait) {
            PopTimeout::Closed => break,
            PopTimeout::Timeout => {}
            PopTimeout::Command(command) => match command {
                Command::Frame {
                    frame_id,
                    pts_us,
                    keyframe,
                    data,
                    input_seq,
                } => {
                    let boosted = keyframe && parity < KEYFRAME_MIN_PARITY;
                    if boosted && fragmenter.set_parity_shards(KEYFRAME_MIN_PARITY).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let framed = fragmenter.fragment(FrameRef {
                        frame_id,
                        pts_us,
                        keyframe,
                        data: data.as_slice(),
                        input_seq,
                    });
                    if boosted && fragmenter.set_parity_shards(parity).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let Ok(packets) = framed else {
                        stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    if cache.insert_batch(&packets).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let parity_due = Instant::now() + PARITY_SPREAD;
                    for packet in packets {
                        if is_parity(&packet) {
                            deferred_parity.push_back((parity_due, packet));
                            continue;
                        }
                        send_paced(
                            socket,
                            pacer,
                            &packet,
                            stats,
                            false,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                            started,
                        );
                    }
                    stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                }
                Command::Audio {
                    pts_us,
                    format,
                    data,
                } => match audio.next_datagram(session_id, datagram_limit, format, pts_us, &data) {
                    Ok(packet) => {
                        // Count before sending so a reader that has seen the
                        // datagram also sees the counter.
                        stats.audio_sent.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                    Err(_) => {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                },
                Command::SetAudioRedundancy(frames) => {
                    audio.set_redundancy(usize::from(frames));
                }
                Command::InputAck(highest) => {
                    let payload = highest.to_be_bytes();
                    let header = PacketHeader {
                        packet_type: PacketType::InputAck,
                        flags: 0,
                        session_id,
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
                        stats.input_acks_sent.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    } else {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Command::Rumble(payload) => {
                    let header = PacketHeader {
                        packet_type: PacketType::Rumble,
                        flags: 0,
                        session_id,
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
                        stats.rumble_sent.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    } else {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Command::Nack(request) if request.fec_group_id == AUDIO_NACK_GROUP => {
                    for packet in audio.retransmit(&request) {
                        // Count before sending so a reader that has seen the
                        // datagram also sees the counter.
                        stats.audio_retransmits.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                }
                Command::Nack(request) => {
                    let now = Instant::now();
                    while recent_nacks.front().is_some_and(|(_, _, at)| {
                        now.saturating_duration_since(*at) >= Duration::from_millis(10)
                    }) {
                        recent_nacks.pop_front();
                    }
                    let key = (request.frame_id, request.fec_group_id);
                    if recent_nacks.iter().any(|(fid, gid, _)| (*fid, *gid) == key) {
                        continue;
                    }
                    if recent_nacks.len() >= 32 {
                        recent_nacks.pop_front();
                    }
                    recent_nacks.push_back((request.frame_id, request.fec_group_id, now));
                    for packet in cache.retransmit(&request) {
                        send_paced(
                            socket,
                            pacer,
                            &packet,
                            stats,
                            true,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                            started,
                        );
                    }
                }
                Command::SetBitrate(bitrate) => {
                    if let Ok(config) =
                        PacerConfig::new(bitrate, PACING_MULTIPLIER, DEFAULT_BURST_BYTES)
                        && let Ok(next) = Pacer::new(config)
                    {
                        *pacer = next;
                    }
                }
                Command::SetParity(shards) => {
                    if fragmenter.set_parity_shards(shards).is_ok() {
                        parity = shards;
                    }
                }
                Command::SetDelayGradient(enabled) => {
                    fragmenter.enable_send_time(enabled);
                }
            },
        }

        let now = Instant::now();
        while deferred_parity.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, packet)) = deferred_parity.pop_front() {
                send_paced(
                    socket,
                    pacer,
                    &packet,
                    stats,
                    false,
                    session_id,
                    cipher,
                    &mut crypto_counter,
                    started,
                );
            }
        }

        let now = Instant::now();
        if now >= next_heartbeat {
            let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let packet = heartbeat_packet(session_id, heartbeat_sequence, elapsed_us);
            heartbeat_sequence = heartbeat_sequence.wrapping_add(1);
            // Count before sending so a reader that has seen the datagram
            // also sees the counter.
            stats.heartbeats_sent.fetch_add(1, Ordering::Relaxed);
            send_once(
                socket,
                &packet,
                stats,
                session_id,
                cipher,
                &mut crypto_counter,
            );
            next_heartbeat = now + heartbeat_interval;
        }
    }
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

fn seal_packet<'a>(
    packet: &'a [u8],
    stats: &SenderStats,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
) -> Option<std::borrow::Cow<'a, [u8]>> {
    use std::borrow::Cow;
    if let Some(cipher) = cipher {
        if let Ok(sealed) = cipher.seal(session_id, *crypto_counter, packet) {
            *crypto_counter = (*crypto_counter).wrapping_add(1);
            Some(Cow::Owned(sealed))
        } else {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
            None
        }
    } else {
        Some(Cow::Borrowed(packet))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn send_paced(
    socket: &UdpSocket,
    pacer: &mut Pacer,
    packet: &[u8],
    stats: &SenderStats,
    retransmit: bool,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
    started: Instant,
) {
    let raw_len = packet.len()
        + if cipher.is_some() {
            crate::crypto::AUTH_OVERHEAD
        } else {
            0
        };
    let bytes = u32::try_from(raw_len).unwrap_or(u32::MAX);
    let delay = pacer.schedule(Instant::now(), bytes);
    if !delay.is_zero() {
        thread::sleep(delay);
    }
    let now_us = u32::try_from(started.elapsed().as_micros() & u128::from(u32::MAX)).unwrap_or(0);
    let mut stamped;
    let packet_to_send = if packet.len() >= crate::packet::EXTENDED_HEADER_SIZE
        && packet
            .get(5)
            .is_some_and(|flags| flags & crate::packet::PacketFlags::SEND_TIME != 0)
    {
        stamped = packet.to_vec();
        if let Some(target) = stamped.get_mut(44..48) {
            target.copy_from_slice(&now_us.to_be_bytes());
        }
        &stamped[..]
    } else {
        packet
    };
    let Some(wire) = seal_packet(packet_to_send, stats, session_id, cipher, crypto_counter) else {
        return;
    };
    if super::dev_loss::should_drop() {
        return;
    }
    match socket.send(&wire) {
        Ok(sent) => {
            stats.packets_sent.fetch_add(1, Ordering::Relaxed);
            stats
                .bytes_sent
                .fetch_add(u64::try_from(sent).unwrap_or(u64::MAX), Ordering::Relaxed);
            if retransmit {
                stats.retransmits.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(_) => {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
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
) {
    let Some(wire) = seal_packet(packet, stats, session_id, cipher, crypto_counter) else {
        return;
    };
    if super::dev_loss::should_drop() {
        return;
    }
    if socket.send(&wire).is_err() {
        stats.send_errors.fetch_add(1, Ordering::Relaxed);
    }
}
