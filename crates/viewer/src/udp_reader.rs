//! OYN2 over UDP: reassembly, NACK, receiver reports and the reorder buffer.
//!
//! Everything in here is the transport crate's state machine driven from one
//! socket loop, the same arrangement the Tauri client uses:
//!
//! - a datagram feeds `Receiver`, which may complete a frame;
//! - completed frames go through a 12 ms reorder buffer so the decoder sees
//!   frame-id order;
//! - a gap asks the host for an IDR rather than feeding the decoder an
//!   undecodable inter-frame;
//! - every 2 ms the receiver's NACK candidates are sent, sealed on the host's
//!   UDP uplink when it offered one, over TCP otherwise;
//! - every 100 ms a receiver report goes to the host, whose ABR decides what
//!   to do with the loss it describes.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_protocol::{TYPE_FEEDBACK, TYPE_NACK, packet};
use oyna_transport::{
    CompletedFrame, FrameReorderer, NackPolicy, Receiver, encode_feedback, encode_nack,
};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::audio::UdpAudio;
use crate::session::{SessionShared, UdpSession, emit_audio};
use crate::sink::{AccessUnit, CloseReason, SessionSink};

/// Largest OYN2 datagram accepted (the hosts never exceed 1200 bytes).
const UDP_RECEIVE_BUFFER: usize = 2_048;
/// How often NACK candidates are collected and the reorder buffer is flushed.
const NACK_TICK: Duration = Duration::from_millis(2);
/// How often a receiver report goes to the host.
const FEEDBACK_TICK: Duration = Duration::from_millis(100);
/// How long a frame may wait for a missing predecessor.
const UDP_REORDER_GRACE: Duration = Duration::from_millis(12);
/// Delay before a sealed NACK's second copy.
const UPLINK_RESEND_DELAY: Duration = Duration::from_millis(6);
/// Minimum gap between two IDR requests caused by loss.
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(100);

/// Unwraps the `u32` PTS OYN2 carries into the session's `u64` timeline.
#[derive(Debug, Default)]
struct PtsUnwrapper {
    last: u32,
    epoch: u64,
    started: bool,
}

impl PtsUnwrapper {
    fn unwrap(&mut self, pts_us: u32) -> u64 {
        if !self.started {
            self.started = true;
            self.last = pts_us;
            return u64::from(pts_us);
        }
        if pts_us < self.last && self.last - pts_us > u32::MAX / 2 {
            self.epoch = self.epoch.saturating_add(1 << 32);
        }
        self.last = pts_us;
        self.epoch + u64::from(pts_us)
    }
}

/// Sends sealed NACKs from the media socket, each twice.
struct UplinkNacks {
    target: SocketAddr,
    resends: VecDeque<(Instant, Vec<u8>)>,
}

impl UplinkNacks {
    fn new(target: SocketAddr) -> Self {
        Self {
            target,
            resends: VecDeque::new(),
        }
    }

    /// Seals and sends one encoded NACK. Returns false when it has to go over
    /// TCP instead: the receiver declined to seal it (the uplink stopped being
    /// answered) or the socket refused the datagram.
    async fn send(
        &mut self,
        socket: &UdpSocket,
        receiver: &mut Receiver,
        encoded: &[u8],
        now: Instant,
    ) -> bool {
        let Some(sealed) = receiver.seal_uplink_nack(encoded, now) else {
            return false;
        };
        if !self.send_datagram(socket, &sealed).await {
            return false;
        }
        if self.resends.len() < 128 {
            self.resends.push_back((now + UPLINK_RESEND_DELAY, sealed));
        }
        true
    }

    /// Sends the second copies that are due.
    async fn flush(&mut self, socket: &UdpSocket, now: Instant) {
        while self.resends.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, datagram)) = self.resends.pop_front() {
                self.send_datagram(socket, &datagram).await;
            }
        }
    }

    async fn send_datagram(&self, socket: &UdpSocket, datagram: &[u8]) -> bool {
        match socket.send_to(datagram, self.target).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(%error, target = %self.target, "OYN2 uplink NACK failed; using TCP");
                false
            }
        }
    }
}

/// Receives until the host ends the session or the handle closes it.
pub(crate) async fn run(
    mut udp: UdpSession,
    shared: Arc<SessionShared>,
    sink: Arc<dyn SessionSink>,
    mut close: watch::Receiver<bool>,
) -> CloseReason {
    let mut reorderer = FrameReorderer::with_grace(UDP_REORDER_GRACE);
    let mut unwrapper = PtsUnwrapper::default();
    let mut audio = UdpAudio::new();
    let mut buffer = vec![0u8; UDP_RECEIVE_BUFFER];
    let policy = NackPolicy::default();
    let mut tick = tokio::time::interval(NACK_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut feedback = tokio::time::interval(FEEDBACK_TICK);
    feedback.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut uplink = udp.uplink_target.map(UplinkNacks::new);
    let mut last_keyframe_request: Option<Instant> = None;
    let mut audio_logged_at = Instant::now();

    loop {
        if *close.borrow() {
            return CloseReason::Closed;
        }
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    return CloseReason::Closed;
                }
            }
            received = udp.socket.recv_from(&mut buffer) => {
                let (length, _source) = match received {
                    Ok(value) => value,
                    Err(error) => {
                        return CloseReason::Disconnected(format!("UDP receive: {error}"));
                    }
                };
                let now = Instant::now();
                let result = udp.receiver.ingest_datagram(&buffer[..length], now);
                while let Some(datagram) = udp.receiver.take_audio() {
                    audio.push(&datagram, now);
                }
                emit_audio(&*sink, &mut audio, now);
                match result {
                    Ok(Some(frame)) => {
                        shared
                            .metrics()
                            .record_receipt(frame.pts_us, shared.clock.now_us());
                        let output = reorderer.push(frame, now);
                        emit_frames(&*sink, &mut unwrapper, output.frames);
                        if output.needs_keyframe {
                            request_keyframe(&shared, &mut last_keyframe_request, now);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        // A corrupt or unrecoverable access unit must not reach
                        // the decoder: resynchronise on an IDR instead.
                        tracing::debug!(?error, "OYN2 access unit rejected");
                        request_keyframe(&shared, &mut last_keyframe_request, now);
                    }
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                if let Some(uplink) = uplink.as_mut() {
                    uplink.flush(&udp.socket, now).await;
                }
                for request in udp.receiver.nack_candidates(now, policy) {
                    let Ok(payload) = encode_nack(&request) else {
                        continue;
                    };
                    let sent = match uplink.as_mut() {
                        Some(uplink) => {
                            uplink
                                .send(&udp.socket, &mut udp.receiver, &payload, now)
                                .await
                        }
                        None => false,
                    };
                    if !sent
                        && let Err(error) = shared.tx.try_send(packet(TYPE_NACK, 0, &payload))
                    {
                        tracing::debug!(%error, "TCP NACK dropped");
                    }
                }
                let output = reorderer.flush(now);
                emit_frames(&*sink, &mut unwrapper, output.frames);
                if output.needs_keyframe {
                    request_keyframe(&shared, &mut last_keyframe_request, now);
                }
                emit_audio(&*sink, &mut audio, now);
                if let Some(request) = audio.nack(now)
                    && let Ok(payload) = encode_nack(&request)
                    && let Err(error) = shared.tx.try_send(packet(TYPE_NACK, 0, &payload))
                {
                    tracing::debug!(%error, "audio NACK dropped");
                }
                let stats = audio.stats();
                if stats.received > 0 && audio_logged_at.elapsed() >= Duration::from_secs(10) {
                    audio_logged_at = now;
                    tracing::info!(
                        received = stats.received,
                        duplicates = stats.duplicates,
                        late = stats.late,
                        recovered = stats.recovered,
                        lost = stats.lost,
                        nacks = stats.nacks,
                        "opus udp audio"
                    );
                }
            }
            _ = feedback.tick() => {
                let report = udp.receiver.report(Instant::now());
                shared
                    .metrics()
                    .record_receiver_report(report.received_packets, report.lost_packets);
                let payload = encode_feedback(&report);
                if let Err(error) = shared.tx.try_send(packet(TYPE_FEEDBACK, 0, &payload)) {
                    tracing::debug!(%error, "receiver report dropped");
                }
            }
        }
    }
}

fn emit_frames(sink: &dyn SessionSink, unwrapper: &mut PtsUnwrapper, frames: Vec<CompletedFrame>) {
    for frame in frames {
        let pts_us = unwrapper.unwrap(frame.pts_us);
        sink.on_video(AccessUnit {
            pts_us,
            keyframe: frame.keyframe,
            data: &frame.data,
        });
    }
}

fn request_keyframe(shared: &SessionShared, last: &mut Option<Instant>, now: Instant) {
    let due = last.is_none_or(|previous| now.duration_since(previous) >= KEYFRAME_REQUEST_INTERVAL);
    if due {
        shared.request_keyframe();
        *last = Some(now);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn pts_unwraps_once_across_the_32_bit_boundary() {
        let mut unwrapper = PtsUnwrapper::default();
        assert_eq!(unwrapper.unwrap(0), 0);
        assert_eq!(
            unwrapper.unwrap(u32::MAX - 1_000),
            u64::from(u32::MAX - 1_000)
        );
        // The host's 32-bit PTS rolls over.
        assert_eq!(unwrapper.unwrap(5), (1 << 32) | 5);
        assert_eq!(unwrapper.unwrap(6), (1 << 32) | 6);
        // A reordered older frame does not add a second epoch.
        assert_eq!(unwrapper.unwrap(4), (1 << 32) | 4);
    }

    #[test]
    fn a_restarting_host_is_not_mistaken_for_a_wrap() {
        let mut unwrapper = PtsUnwrapper::default();
        assert_eq!(unwrapper.unwrap(1_000_000), 1_000_000);
        // A small backwards step is a reorder, not a wrap.
        assert_eq!(unwrapper.unwrap(900_000), 900_000);
    }
}
