//! OYN2 over UDP: reassembly, NACK, receiver reports and the reorder buffer,
//! plus the plan 10 input path.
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
//! - every 100 ms a receiver report goes to the host, whose ABR decides what to
//!   do with the loss it describes;
//! - input from the shell is sealed into `InputBatch` datagrams on the same
//!   socket and uplink (one counter shared with the NACKs), mirrored on OYN1
//!   type 28 after 40 ms, and abandoned for the legacy path if the host never
//!   acknowledges it (plan 10 M2).
//!
//! The host's **InputAck (13)** arrives on this socket too. Its clear header
//! names the type, so only such datagrams are decrypted; a malformed or
//! unauthenticated one is counted and dropped.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_protocol::{TYPE_FEEDBACK, TYPE_INPUT_SEQ, TYPE_NACK, packet};
use oyna_transport::{
    CompletedFrame, FrameReorderer, NackPolicy, Receiver, encode_feedback, encode_nack,
};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::audio::UdpAudio;
use crate::input::InputRequest;
use crate::input_udp::{
    Accepted, ControlOpener, InputChannel, InputCounters, InputQueue, UDP_GIVE_UP_AFTER,
    legacy_packet,
};
use crate::session::{SessionLink, SessionShared, UdpSession, emit_audio};
use crate::sink::{AccessUnit, CloseReason, SessionSink};

/// Largest OYN2 datagram accepted (the hosts never exceed 1200 bytes).
const UDP_RECEIVE_BUFFER: usize = 2_048;
/// How often NACK candidates are collected and the reorder buffer is flushed.
const NACK_TICK: Duration = Duration::from_millis(2);
/// How often the media socket sends a keepalive to the host.
///
/// Stateful firewalls (Windows does this) only let the host's video back in
/// while the client's outbound mapping is fresh. A still desktop sends nothing
/// from the client for minutes, the mapping expires, and the picture freezes
/// even though the host keeps sending. A byte every half second keeps it alive;
/// the host ignores datagrams shorter than an OYN2 header.
const MEDIA_KEEPALIVE: Duration = Duration::from_millis(500);
/// How often a receiver report goes to the host.
const FEEDBACK_TICK: Duration = Duration::from_millis(100);
/// How often the input coalescing and mirror timers are checked. One
/// millisecond is the plan's pointer coalescing window and well inside the
/// 40 ms mirror policy.
const INPUT_TICK: Duration = Duration::from_millis(1);
/// Delay before a sealed NACK's second copy.
const UPLINK_RESEND_DELAY: Duration = Duration::from_millis(6);
/// Minimum gap between two IDR requests caused by loss.
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(250);

/// How long a frame may wait for a missing predecessor before jumping to an IDR.
///
/// Covers detection plus at least two NACK round trips so a repair already in
/// flight is not thrown away on a busy wireless link.
fn reorder_grace(rtt: Option<Duration>) -> Duration {
    let rtt = rtt.unwrap_or(Duration::from_millis(20));
    (rtt * 3 + Duration::from_millis(35))
        .clamp(Duration::from_millis(60), Duration::from_millis(150))
}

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

/// The plan 10 sender: the sequence window, the coalescing timer and the
/// fallback decision, driven from this task so it shares the socket, the
/// uplink sealer and the host's acks with the receiver.
struct InputSender {
    queue: InputQueue,
    target: SocketAddr,
    /// Where the input-to-photon measurement keeps its send times.
    shared: Arc<SessionShared>,
    counters: Arc<InputCounters>,
    /// When the first datagram left; the 300 ms give-up clock.
    first_send: Option<Instant>,
    /// Whether the host ever acknowledged a datagram.
    got_ack: bool,
    /// UDP input was given up: input is TCP-only and only the unmirrored run
    /// is retried on OYN1 28 until it is queued.
    fallback: bool,
}

impl InputSender {
    fn new(target: SocketAddr, counters: Arc<InputCounters>, shared: Arc<SessionShared>) -> Self {
        Self {
            queue: InputQueue::new(),
            target,
            shared,
            counters,
            first_send: None,
            got_ack: false,
            fallback: false,
        }
    }

    /// One shell event.
    async fn accept(
        &mut self,
        request: InputRequest,
        socket: &UdpSocket,
        receiver: &mut Receiver,
        link: &SessionLink,
    ) {
        if self.fallback {
            // A relative request carries a running total and the legacy path
            // carries deltas, so it cannot be converted here: the shell sends
            // the delta itself once the sequenced path is gone. Anything still
            // in the window was mirrored on OYN1 28 when the path was given up.
            if let Some(packet) = legacy_packet(request) {
                link.enqueue(packet);
            } else {
                tracing::debug!("dropping a relative total after the UDP fallback");
            }
            return;
        }
        let now = Instant::now();
        let accepted = self.queue.accept(request, now);
        self.deliver(accepted, now, socket, receiver, link).await;
    }

    /// After a state change: forced mirrors, then the datagram.
    async fn deliver(
        &mut self,
        accepted: Accepted,
        now: Instant,
        socket: &UdpSocket,
        receiver: &mut Receiver,
        link: &SessionLink,
    ) {
        self.counters.sequenced.fetch_add(
            u64::try_from(accepted.sequenced).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
        // Every sequence handed out left at `now`; the frame tagged with it
        // arrives later and closes the measurement (plan 14 M7).
        for seq in accepted.seqs {
            self.shared.note_input_sent(seq, now);
        }
        for (seq, payload) in accepted.forced {
            if !self.mirror(&payload, link) {
                self.queue.unmirror(seq);
            }
        }
        if let Some(payload) = accepted.datagram {
            self.send_datagram(&payload, now, socket, receiver).await;
        }
        self.publish();
    }

    /// The 1 ms timer: a coalesced move, due mirrors, and the give-up clock.
    async fn tick(&mut self, socket: &UdpSocket, receiver: &mut Receiver, link: &SessionLink) {
        let now = Instant::now();
        if !self.fallback {
            if let Some(payload) = self.queue.flush_coalesced(now) {
                self.send_datagram(&payload, now, socket, receiver).await;
            }
            for seq in self.queue.mirrors_due(now) {
                if let Some(payload) = self.queue.mark_mirrored(seq)
                    && !self.mirror(&payload, link)
                {
                    self.queue.unmirror(seq);
                }
            }
            if !self.got_ack
                && self
                    .first_send
                    .is_some_and(|sent| now.saturating_duration_since(sent) >= UDP_GIVE_UP_AFTER)
            {
                self.give_up(now, link);
            }
        }
        // Retries anything whose mirror could not be queued, including the
        // whole run when UDP was just abandoned.
        if self.fallback {
            self.mirror_all(link);
        }
        self.publish();
    }

    /// Queues one OYN1 type 28 copy. TCP is reliable, so one copy is enough;
    /// the caller puts the sequence back if the local queue was full.
    fn mirror(&mut self, payload: &[u8], link: &SessionLink) -> bool {
        if link.try_enqueue(packet(TYPE_INPUT_SEQ, 0, payload)) {
            self.counters
                .mirrors
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    fn mirror_all(&mut self, link: &SessionLink) {
        for seq in self.queue.unmirrored() {
            if let Some(payload) = self.queue.mark_mirrored(seq)
                && !self.mirror(&payload, link)
            {
                self.queue.unmirror(seq);
            }
        }
    }

    /// Gives the UDP path up for this link. Every outstanding sequence goes on
    /// the reliable path at once, so the host's sequencer finishes the run and
    /// new events can switch to OYN1 4/5 without leaving a gap.
    fn give_up(&mut self, now: Instant, link: &SessionLink) {
        self.queue.flush_move(now);
        self.mirror_all(link);
        self.fallback = true;
        link.disable_udp_input();
        self.counters
            .fallback
            .store(true, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(
            sent = self
                .counters
                .datagrams
                .load(std::sync::atomic::Ordering::Relaxed),
            "no UDP input acknowledgement; input is TCP-only for this link"
        );
    }

    fn acknowledge(&mut self, highest: u32) {
        self.got_ack = true;
        self.queue.acknowledge(highest);
        self.counters.note_ack(highest);
        self.publish();
    }

    async fn send_datagram(
        &mut self,
        payload: &[u8],
        now: Instant,
        socket: &UdpSocket,
        receiver: &mut Receiver,
    ) {
        let Some(sealed) = receiver.seal_uplink_input(payload) else {
            self.counters
                .dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        };
        match socket.send_to(&sealed, self.target).await {
            Ok(_) => {
                self.counters
                    .datagrams
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.first_send.get_or_insert(now);
            }
            Err(error) => {
                self.counters
                    .dropped
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::warn!(%error, target = %self.target, "OYN2 input datagram failed");
            }
        }
    }

    fn publish(&self) {
        self.counters
            .pending
            .store(self.queue.pending(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// The next shell event, or never when this link has no input queue.
async fn next_command(commands: Option<&mut mpsc::Receiver<InputRequest>>) -> Option<InputRequest> {
    match commands {
        Some(commands) => commands.recv().await,
        None => std::future::pending().await,
    }
}

/// Receives until the host ends the session or the handle closes it.
pub(crate) async fn run(
    mut udp: UdpSession,
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    mut close: watch::Receiver<bool>,
    input: Option<InputChannel>,
) -> CloseReason {
    let _timer_guard = oyna_transport::HighResTimerGuard::acquire();
    let sink = Arc::clone(shared.sink());
    let mut reorderer = FrameReorderer::with_grace(reorder_grace(None));
    let mut last_keepalive: Option<Instant> = None;
    let mut unwrapper = PtsUnwrapper::default();
    let mut audio = UdpAudio::new();
    let mut buffer = vec![0u8; UDP_RECEIVE_BUFFER];
    let mut tick = tokio::time::interval(NACK_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut feedback = tokio::time::interval(FEEDBACK_TICK);
    feedback.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut input_tick = tokio::time::interval(INPUT_TICK);
    input_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut uplink = udp.uplink_target.map(UplinkNacks::new);
    let mut last_keyframe_request: Option<Instant> = None;
    let mut audio_logged_at = Instant::now();

    // Plan 10: the sequenced input sender shares this task's socket, receiver
    // (its uplink sealer and counter) and acknowledgement datagrams.
    let mut commands = input.map(|channel| channel.commands);
    let mut sender = udp.uplink_target.map(|target| {
        InputSender::new(
            target,
            Arc::clone(link.input_counters()),
            Arc::clone(&shared),
        )
    });
    if commands.is_some() && sender.is_none() {
        // Defensive: the queue is only installed with an uplink target.
        commands = None;
    }

    let session_started = Instant::now();
    let mut first_packet_received = false;
    let mut last_udp_rx: Option<Instant> = None;
    let mut fallback_triggered = false;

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
            command = next_command(commands.as_mut()) => {
                match command {
                    Some(request) => {
                        if let Some(sender) = sender.as_mut() {
                            sender
                                .accept(request, &udp.socket, &mut udp.receiver, &link)
                                .await;
                        } else if let Some(packet) = legacy_packet(request) {
                            link.enqueue(packet);
                        }
                    }
                    None => commands = None,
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
                first_packet_received = true;
                last_udp_rx = Some(now);
                link.note_rx();
                let datagram = buffer.get(..length).unwrap_or_default();
                // Plan 10: an InputAck is not media. Its clear header names the
                // type, so only acks are decrypted; a bad one is counted and
                // dropped, never a session error.
                if ControlOpener::looks_like_ack(datagram) {
                    if let Some(ack) = udp
                        .control_opener
                        .as_ref()
                        .and_then(|opener| opener.open(datagram))
                    {
                        if let Some(sender) = sender.as_mut() {
                            sender.acknowledge(ack.highest_contiguous_seq);
                        }
                    } else {
                        link.input_counters()
                            .malformed_acks
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        tracing::debug!(length, "dropping an unauthenticated input ack");
                    }
                    continue;
                }
                // Phase 3 plan 03: rumble is a sealed control datagram too, and
                // its ttl is what stops a motor whose "stop" was lost.
                if ControlOpener::looks_like_rumble(datagram) {
                    if let Some(command) = udp
                        .control_opener
                        .as_ref()
                        .and_then(|opener| opener.open_rumble(datagram))
                    {
                        shared.apply_rumble(command, now);
                    } else {
                        tracing::debug!(length, "dropping an unauthenticated rumble");
                    }
                    continue;
                }
                let result = udp.receiver.ingest_datagram(datagram, now);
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
                        emit_frames(&*sink, &shared, &mut unwrapper, output.frames);
                        if output.needs_keyframe {
                            request_keyframe(
                                &shared,
                                &mut last_keyframe_request,
                                now,
                                udp.receiver.rtt_at(now),
                            );
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        // A corrupt or unrecoverable access unit must not reach
                        // the decoder: resynchronise on an IDR instead.
                        tracing::warn!(?error, "OYN2 access unit rejected");
                        request_keyframe(
                            &shared,
                            &mut last_keyframe_request,
                            now,
                            udp.receiver.rtt_at(now),
                        );
                    }
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                if !fallback_triggered {
                    let need_fallback = if first_packet_received {
                        last_udp_rx.is_some_and(|last| {
                            now.saturating_duration_since(last) >= Duration::from_secs(3)
                        })
                    } else {
                        now.saturating_duration_since(session_started) >= Duration::from_secs(1)
                    };
                    if need_fallback {
                        fallback_triggered = true;
                        tracing::warn!("OYN2 UDP connection stalled or dropped; triggering TCP fallback (Phase 2 D7)");
                        shared.trigger_tcp_fallback();
                    }
                }
                if let Some(uplink) = uplink.as_mut() {
                    uplink.flush(&udp.socket, now).await;
                }
                if let Some(target) = udp.uplink_target
                    && last_keepalive
                        .is_none_or(|last| now.saturating_duration_since(last) >= MEDIA_KEEPALIVE)
                {
                    last_keepalive = Some(now);
                    if let Err(error) = udp.socket.send_to(&[0u8], target).await {
                        tracing::debug!(?error, "media keepalive failed");
                    }
                }
                let rtt = udp.receiver.rtt_at(now);
                reorderer.set_grace(reorder_grace(rtt));
                let policy = NackPolicy::adaptive(rtt).within_frame(udp.frame_interval);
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
                    if !sent {
                        link.enqueue(packet(TYPE_NACK, 0, &payload));
                    }
                }
                let output = reorderer.flush(now);
                emit_frames(&*sink, &shared, &mut unwrapper, output.frames);
                if output.needs_keyframe {
                    request_keyframe(&shared, &mut last_keyframe_request, now, rtt);
                }
                emit_audio(&*sink, &mut audio, now);
                if let Some(request) = audio.nack(now)
                    && let Ok(payload) = encode_nack(&request)
                {
                    link.enqueue(packet(TYPE_NACK, 0, &payload));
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
                let mut report = udp.receiver.report(Instant::now());
                let frame_interval_ms = udp
                    .frame_interval
                    .map_or(0, |d| u32::try_from(d.as_millis()).unwrap_or(0));
                report.arrival_gap_p95_ms =
                    report.arrival_gap_p95_ms.saturating_sub(frame_interval_ms);
                shared
                    .metrics()
                    .record_receiver_report(report.received_packets, report.lost_packets);
                let payload = encode_feedback(&report);
                link.enqueue(packet(TYPE_FEEDBACK, 0, &payload));
            }
            _ = input_tick.tick() => {
                if let Some(sender) = sender.as_mut() {
                    sender
                        .tick(&udp.socket, &mut udp.receiver, &link)
                        .await;
                }
            }
        }
    }
}

fn emit_frames(
    sink: &dyn SessionSink,
    shared: &SessionShared,
    unwrapper: &mut PtsUnwrapper,
    frames: Vec<CompletedFrame>,
) {
    for frame in frames {
        let pts_us = unwrapper.unwrap(frame.pts_us);
        // The frame is ready for the decoder now. A shell that wants to measure
        // to the actual present calls `report_frame_ready` itself instead.
        shared.note_frame_ready(frame.input_seq, Instant::now());
        sink.on_video(AccessUnit {
            pts_us,
            keyframe: frame.keyframe,
            data: &frame.data,
            input_seq: frame.input_seq,
        });
    }
}

fn request_keyframe(
    shared: &SessionShared,
    last: &mut Option<Instant>,
    now: Instant,
    rtt: Option<Duration>,
) {
    let spacing = KEYFRAME_REQUEST_INTERVAL.max(rtt.unwrap_or_default() * 2);
    let due = last.is_none_or(|previous| now.duration_since(previous) >= spacing);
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
