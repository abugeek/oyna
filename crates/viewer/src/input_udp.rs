//! Viewer-side input over OYN2 UDP, with redundancy and a TCP mirror (plan 10
//! M2).
//!
//! The host half (merged) applies input from either path through one sequencer:
//! strictly in sequence order, once, holding later events behind a gap for up
//! to a second. This module is the sender it expects.
//!
//! ```text
//! shell ─► send_pointer/send_key ─► queue ─► OYN2 InputBatch (sealed)
//!                                     │            every unacknowledged event
//!                                     │            + the newest pointer position
//!                                     └─ 40 ms ─► OYN1 type 28, one event
//!                                                  (the same sequence)
//! ```
//!
//! Rules this module keeps:
//!
//! - **One counter.** Every wire event gets one `u32` from `InputQueue`'s
//!   `next_seq`, starting at 0 for the link (the host's sequencer assumes the
//!   session begins at 0). A resume is a new host session, so the counter
//!   restarts with the link.
//! - **Redundancy.** Each datagram carries every unacknowledged button, key and
//!   scroll event plus the newest pointer *position*. Because the host applies
//!   purely in sequence order, a pointer sequence is never simply omitted: the
//!   positions of older unacknowledged moves are replaced by the newest one
//!   (their masks are kept), so the sequence stays contiguous while no stale
//!   position is ever sent. Filling each outstanding move with the newest
//!   position is what "old positions are dropped" means for a strict in-order
//!   receiver. Game input follows the same rule with its own granularity: an
//!   outstanding relative total is replaced by the newest total for its stream,
//!   and an outstanding pad snapshot by the newest snapshot for its pad, because
//!   both are idempotent snapshots rather than deltas.
//! - **No batching delay.** A button, key or scroll goes out in a datagram as
//!   soon as it arrives. Moves are coalesced to at most one per millisecond.
//!   Pad snapshots are coalesced by [`crate::gamepad::PadScheduler`] before they
//!   reach this queue.
//! - **Mirror.** An event still unacknowledged 40 ms after its first send is
//!   sent once on OYN1 type 28 with the same sequence. TCP is reliable, so one
//!   copy is enough; an acknowledgement that covers it stops any further work.
//! - **Fallback.** If no datagram is acknowledged within 300 ms of the first
//!   one, the whole run is mirrored at once and input switches back to the
//!   legacy OYN1 path. Input never waits on UDP.
//!
//! The host acknowledges the highest contiguous sequence with a sealed OYN2
//! **InputAck (13)**; [`ControlOpener`] authenticates and decodes it. A
//! malformed or unauthenticated ack is counted and dropped, never surfaced as
//! an error.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use oyna_protocol::MouseAction;
use oyna_protocol::gamepad::{GamepadState, Rumble};
use oyna_protocol::input_udp::{InputAck, InputBatch, InputEvent, MAX_INPUT_BATCH};
use oyna_transport::{MediaCipher, PacketHeader, PacketType};
use tokio::sync::mpsc;

use crate::input::{InputMode, InputRequest, InputStats};

/// How long an unacknowledged sequence waits before it is mirrored on OYN1 28.
pub(crate) const MIRROR_AFTER: Duration = Duration::from_millis(40);
/// Fastest rate a pointer move is sent at (the plan's one per millisecond).
pub(crate) const POINTER_COALESCE: Duration = Duration::from_millis(1);
/// How long the very first input datagram may go unacknowledged before input
/// falls back to the legacy path. Input never blocks on UDP.
pub(crate) const UDP_GIVE_UP_AFTER: Duration = Duration::from_millis(300);
/// Commands that may wait for the session task before a shell's send drops.
pub(crate) const INPUT_QUEUE: usize = 256;

/// What may replace an outstanding event in the redundancy window.
///
/// Only idempotent events are replaced: a click, a key or a scroll must arrive
/// exactly once, while a position, a running total and a pad snapshot describe
/// a state the newest copy already carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replace {
    /// Never replaced.
    No,
    /// A bare move: the newest pointer position replaces its coordinates.
    Pointer,
    /// A relative total: the newest totals for its stream replace it.
    Relative(u8),
    /// A pad snapshot: the newest snapshot for its pad replaces it.
    Gamepad(u8),
}

/// One unacknowledged sequence.
#[derive(Debug, Clone)]
struct Pending {
    event: InputEvent,
    /// What the newest copy of this event may replace it with.
    replace: Replace,
    /// When the sequence first left the machine.
    first_sent: Instant,
    /// Its TCP mirror has been queued (or is being queued) and it no longer
    /// needs UDP redundancy.
    mirrored: bool,
}

/// What accepting one shell event produced.
#[derive(Debug, Default)]
pub(crate) struct Accepted {
    /// A datagram to send now.
    pub(crate) datagram: Option<Vec<u8>>,
    /// Events the 64-event window cap forced onto the TCP mirror this instant.
    /// They are marked mirrored; the caller enqueues them and calls
    /// [`InputQueue::unmirror`] for any it could not queue.
    pub(crate) forced: Vec<(u32, Vec<u8>)>,
    /// How many wire events got a sequence.
    pub(crate) sequenced: usize,
    /// The sequences handed out, in order. Filled by [`InputQueue::accept`].
    pub(crate) seqs: Vec<u32>,
}

/// The sender's pure state: sequence numbers, the redundancy window, pointer
/// coalescing and the mirror schedule. No I/O, so the policy is unit-tested
/// without a socket or a clock.
#[derive(Debug)]
pub(crate) struct InputQueue {
    /// The next sequence to hand out. The host's sequencer starts at 0 too.
    next_seq: u32,
    /// Sequences the host has not acknowledged, in sequence order.
    unacked: BTreeMap<u32, Pending>,
    /// The newest pointer position seen, used for older outstanding moves.
    newest_position: Option<(u16, u16)>,
    /// The newest running total per stream, used for older outstanding
    /// relative events. The button mask is not part of it: each event keeps its
    /// own, so a click is never replayed early by a later move.
    newest_relative: BTreeMap<u8, (i32, i32)>,
    /// The newest snapshot per pad, used for older outstanding pad events.
    newest_pad: BTreeMap<u8, GamepadState>,
    /// What the host has last been told about the pointer, to skip a redundant
    /// position (the scroll path and repeated moves).
    last_pointer: Option<(u16, u16, u8)>,
    /// What the host has last been told about relative motion, to skip a
    /// repeated total (a pointer-locked mouse that reports no movement).
    last_relative: Option<(i32, i32, u8)>,
    /// A move waiting out the one-millisecond coalescing window.
    pending_move: Option<(u16, u16, u8)>,
    /// When the last move was sequenced; `None` before the first.
    last_move_at: Option<Instant>,
    /// The highest acknowledged sequence.
    acked: Option<u32>,
    /// Datagrams built, for the stats and the tests.
    datagrams: u64,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl InputQueue {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            next_seq: 0,
            unacked: BTreeMap::new(),
            newest_position: None,
            newest_relative: BTreeMap::new(),
            newest_pad: BTreeMap::new(),
            last_pointer: None,
            last_relative: None,
            pending_move: None,
            last_move_at: None,
            acked: None,
            datagrams: 0,
        }
    }

    /// Accepts one shell event.
    ///
    /// Returns the datagram to send (if any) and any event the window cap
    /// forced onto the TCP mirror. Never blocks and never grows without bound:
    /// the window is the unacknowledged set, and events leave it when the host
    /// acknowledges them or when the mirror takes them.
    pub(crate) fn accept(&mut self, request: InputRequest, now: Instant) -> Accepted {
        let before = self.next_seq;
        let mut accepted = self.accept_inner(request, now);
        // Every sequence handed out in this call left at `now`, which is what
        // the input-to-photon measurement needs (plan 14 M7). A wrap past
        // `u32::MAX` makes the range empty, losing one measurement in four
        // billion rather than mis-recording one.
        accepted.seqs = (before..self.next_seq).collect();
        accepted
    }

    fn accept_inner(&mut self, request: InputRequest, now: Instant) -> Accepted {
        match request {
            InputRequest::Pointer(event) if event.action == MouseAction::Move => {
                return self.accept_move(event.x, event.y, event.buttons, now);
            }
            InputRequest::Relative {
                total_dx,
                total_dy,
                buttons,
            } => return self.accept_relative(total_dx, total_dy, buttons, now),
            InputRequest::Gamepad(state) => return self.accept_gamepad(state, now),
            other => other,
        };
        // Any other event is ordered after a waiting move.
        let mut out = Accepted::default();
        let before = self.next_seq;
        self.flush_pending_move(now);

        for (event, replaceable) in request.wire() {
            if let InputEvent::Pointer { x, y, buttons, .. } = event {
                if self.last_pointer == Some((x, y, buttons)) {
                    // The host already has this exact pointer state; replaying
                    // it under a new sequence only costs a slot.
                    continue;
                }
                self.newest_position = Some((x, y));
            }
            let replace = if replaceable {
                Replace::Pointer
            } else {
                Replace::No
            };
            self.push(event, replace, now);
        }
        out.sequenced = usize::try_from(self.next_seq.wrapping_sub(before)).unwrap_or(0);
        self.finish(&mut out);
        out
    }

    /// Sequences one running total for pointer-locked motion.
    ///
    /// A total that repeats the last one sent is skipped: the host would inject
    /// nothing, so the sequence would only cost a slot. A newer total replaces
    /// every outstanding one for its stream, which is what makes a lost
    /// datagram cost nothing.
    ///
    /// A change in the button mask is never replaceable, because a click at an
    /// unchanged total would otherwise be replaced away by the next move and
    /// never injected. The host injects the mask change with a zero delta, so
    /// the click lands without moving the cursor.
    fn accept_relative(
        &mut self,
        total_x: i32,
        total_y: i32,
        buttons: u8,
        now: Instant,
    ) -> Accepted {
        let mut out = Accepted::default();
        let previous = self.last_relative;
        if previous == Some((total_x, total_y, buttons)) {
            return out;
        }
        self.flush_pending_move(now);
        let stream_id = crate::input::INPUT_STREAM;
        let before = self.next_seq;
        // The host's mask starts at zero, so the first event only counts as a
        // change when it presses something.
        let mask_changed = previous.map_or(0, |(_, _, mask)| mask) != buttons;
        self.newest_relative.insert(stream_id, (total_x, total_y));
        self.last_relative = Some((total_x, total_y, buttons));
        self.push(
            InputEvent::Relative {
                stream_id,
                total_dx: total_x,
                total_dy: total_y,
                buttons,
            },
            if mask_changed {
                Replace::No
            } else {
                Replace::Relative(stream_id)
            },
            now,
        );
        out.sequenced = usize::try_from(self.next_seq.wrapping_sub(before)).unwrap_or(0);
        self.finish(&mut out);
        out
    }

    /// Sequences one complete pad snapshot.
    ///
    /// A snapshot is a full state, so the newest one for a pad replaces every
    /// outstanding one: a lost datagram is repaired by the next keep-alive and
    /// a duplicate injects nothing.
    fn accept_gamepad(&mut self, state: GamepadState, now: Instant) -> Accepted {
        let mut out = Accepted::default();
        self.flush_pending_move(now);
        self.newest_pad.insert(state.pad, state);
        self.push(
            InputEvent::Gamepad { state },
            Replace::Gamepad(state.pad),
            now,
        );
        out.sequenced = 1;
        self.finish(&mut out);
        out
    }

    /// Coalesces a move: within one millisecond of the last one, only the
    /// newest position is kept and it is sent when the window closes.
    fn accept_move(&mut self, x: u16, y: u16, buttons: u8, now: Instant) -> Accepted {
        let mut out = Accepted::default();
        if let Some(last) = self.last_move_at
            && now.saturating_duration_since(last) < POINTER_COALESCE
        {
            // Replace the waiting move; a second within the window costs no
            // sequence, so no hole can form.
            self.pending_move = Some((x, y, buttons));
            return out;
        }
        let before = self.next_seq;
        self.flush_pending_move(now);
        self.push(pointer(x, y, buttons), Replace::Pointer, now);
        self.last_move_at = Some(now);
        self.newest_position = Some((x, y));
        self.last_pointer = Some((x, y, buttons));
        out.sequenced = usize::try_from(self.next_seq.wrapping_sub(before)).unwrap_or(0);
        self.finish(&mut out);
        out
    }

    /// Sends a waiting coalesced move once its millisecond has passed.
    pub(crate) fn flush_coalesced(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.pending_move?;
        let due = self
            .last_move_at
            .is_none_or(|last| now.saturating_duration_since(last) >= POINTER_COALESCE);
        if !due {
            return None;
        }
        self.flush_pending_move(now);
        self.datagram()
    }

    /// Sequences a waiting coalesced move without sending a datagram. Used when
    /// the UDP path is given up: the move joins the run that is mirrored.
    pub(crate) fn flush_move(&mut self, now: Instant) {
        self.flush_pending_move(now);
    }

    fn flush_pending_move(&mut self, now: Instant) {
        if let Some((x, y, buttons)) = self.pending_move.take() {
            self.push(pointer(x, y, buttons), Replace::Pointer, now);
            self.last_move_at = Some(now);
            self.newest_position = Some((x, y));
            self.last_pointer = Some((x, y, buttons));
        }
    }

    fn push(&mut self, event: InputEvent, replace: Replace, now: Instant) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.unacked.insert(
            seq,
            Pending {
                event,
                replace,
                first_sent: now,
                mirrored: false,
            },
        );
    }

    /// After a change: force the oldest events onto TCP while the window is
    /// over the datagram cap, then build the datagram.
    fn finish(&mut self, out: &mut Accepted) {
        while self.unmirrored_count() > MAX_INPUT_BATCH {
            let Some(seq) = self
                .unacked
                .iter()
                .find(|(_, pending)| !pending.mirrored)
                .map(|(&seq, _)| seq)
            else {
                break;
            };
            if let Some(payload) = self.mark_mirrored(seq) {
                out.forced.push((seq, payload));
            }
        }
        out.datagram = self.datagram();
    }

    /// The datagram for the current window: every unmirrored event, oldest
    /// first, with outstanding move positions replaced by the newest one.
    fn datagram(&mut self) -> Option<Vec<u8>> {
        let events = self
            .unacked
            .iter()
            .filter(|(_, pending)| !pending.mirrored)
            .map(|(&seq, pending)| (seq, self.encode(pending)))
            .collect::<Vec<_>>();
        if events.is_empty() {
            return None;
        }
        let batch = InputBatch { events };
        match batch.encode() {
            Ok(payload) => {
                self.datagrams = self.datagrams.saturating_add(1);
                Some(payload)
            }
            Err(error) => {
                tracing::warn!(?error, "could not encode an input batch");
                None
            }
        }
    }

    /// One event as it goes on the wire: an idempotent event may borrow the
    /// newest copy of itself, its own button mask is kept so a drag or a click
    /// is never replayed early.
    fn encode(&self, pending: &Pending) -> InputEvent {
        match (pending.replace, pending.event) {
            (
                Replace::Pointer,
                InputEvent::Pointer {
                    stream_id, buttons, ..
                },
            ) => match self.newest_position {
                Some((x, y)) => InputEvent::Pointer {
                    stream_id,
                    x,
                    y,
                    buttons,
                },
                None => pending.event,
            },
            (Replace::Relative(stream_id), InputEvent::Relative { buttons, .. }) => {
                match self.newest_relative.get(&stream_id) {
                    Some(&(total_x, total_y)) => InputEvent::Relative {
                        stream_id,
                        total_dx: total_x,
                        total_dy: total_y,
                        // Its own mask: a click that arrived later must not be
                        // replayed before its sequence.
                        buttons,
                    },
                    None => pending.event,
                }
            }
            (Replace::Gamepad(pad), InputEvent::Gamepad { .. }) => {
                match self.newest_pad.get(&pad) {
                    Some(&state) => InputEvent::Gamepad { state },
                    None => pending.event,
                }
            }
            _ => pending.event,
        }
    }

    /// Sequences due for a TCP mirror, oldest first.
    #[must_use]
    pub(crate) fn mirrors_due(&self, now: Instant) -> Vec<u32> {
        self.unacked
            .iter()
            .filter(|(_, pending)| {
                !pending.mirrored
                    && now.saturating_duration_since(pending.first_sent) >= MIRROR_AFTER
            })
            .map(|(&seq, _)| seq)
            .collect()
    }

    /// Every sequence that has not been mirrored yet, oldest first. Used when
    /// the UDP path is given up.
    #[must_use]
    pub(crate) fn unmirrored(&self) -> Vec<u32> {
        self.unacked
            .iter()
            .filter(|(_, pending)| !pending.mirrored)
            .map(|(&seq, _)| seq)
            .collect()
    }

    /// Marks `seq` mirrored and returns the one-event batch for OYN1 type 28.
    pub(crate) fn mark_mirrored(&mut self, seq: u32) -> Option<Vec<u8>> {
        self.unacked.get_mut(&seq)?.mirrored = true;
        let pending = self.unacked.get(&seq)?;
        let event = self.encode(pending);
        InputBatch {
            events: vec![(seq, event)],
        }
        .encode()
        .ok()
    }

    /// Puts a sequence back into the UDP window after its mirror could not be
    /// queued (the control queue was full).
    pub(crate) fn unmirror(&mut self, seq: u32) {
        if let Some(pending) = self.unacked.get_mut(&seq) {
            pending.mirrored = false;
        }
    }

    /// Records the host's highest contiguous sequence: those events need no
    /// datagram or mirror any more.
    pub(crate) fn acknowledge(&mut self, highest: u32) {
        while let Some((&seq, _)) = self.unacked.first_key_value() {
            if seq > highest {
                break;
            }
            self.unacked.remove(&seq);
        }
        if self.acked.is_none_or(|previous| highest > previous) {
            self.acked = Some(highest);
        }
    }

    /// The highest acknowledged sequence, if the host ever answered.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn acked(&self) -> Option<u32> {
        self.acked
    }

    /// Events waiting for an acknowledgement or a mirror.
    #[must_use]
    pub(crate) fn pending(&self) -> usize {
        self.unacked.len()
    }

    /// Events still in the UDP redundancy window.
    #[must_use]
    pub(crate) fn unmirrored_count(&self) -> usize {
        self.unacked
            .values()
            .filter(|pending| !pending.mirrored)
            .count()
    }

    /// Whether a coalesced move is waiting.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_pending_move(&self) -> bool {
        self.pending_move.is_some()
    }
}

fn pointer(x: u16, y: u16, buttons: u8) -> InputEvent {
    InputEvent::Pointer {
        stream_id: crate::input::INPUT_STREAM,
        x,
        y,
        buttons,
    }
}

/// The shell's queue into the session's input task.
#[derive(Debug)]
pub(crate) struct InputChannel {
    pub(crate) commands: mpsc::Receiver<InputRequest>,
}

/// Live input counters shared between the session task and the handle.
#[derive(Debug, Default)]
pub(crate) struct InputCounters {
    /// This link has a sealed OYN2 uplink, so UDP input is possible at all.
    pub(crate) udp_capable: AtomicBool,
    /// The host's capabilities offered `udpInput` and the queue exists.
    pub(crate) enabled: AtomicBool,
    /// UDP input was given up after the first datagram went unanswered.
    pub(crate) fallback: AtomicBool,
    pub(crate) sequenced: AtomicU64,
    pub(crate) datagrams: AtomicU64,
    pub(crate) mirrors: AtomicU64,
    /// Highest acknowledged sequence plus one; zero means none.
    pub(crate) acked_plus_one: AtomicU32,
    pub(crate) malformed_acks: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) pending: AtomicUsize,
}

impl InputCounters {
    /// A snapshot for the shell.
    #[must_use]
    pub(crate) fn snapshot(&self) -> InputStats {
        let enabled = self.enabled.load(Ordering::Relaxed);
        let fallback = self.fallback.load(Ordering::Relaxed);
        let mode = if fallback {
            InputMode::UdpGivenUp
        } else if enabled {
            InputMode::Udp
        } else {
            InputMode::Tcp
        };
        InputStats {
            mode,
            sequenced: self.sequenced.load(Ordering::Relaxed),
            datagrams: self.datagrams.load(Ordering::Relaxed),
            mirrors: self.mirrors.load(Ordering::Relaxed),
            acked: match self.acked_plus_one.load(Ordering::Relaxed) {
                0 => None,
                value => Some(value - 1),
            },
            malformed_acks: self.malformed_acks.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            pending: self.pending.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn note_ack(&self, highest: u32) {
        self.acked_plus_one
            .store(highest.saturating_add(1), Ordering::Relaxed);
    }
}

/// Authenticates the host's sealed OYN2 control datagrams: `InputAck` and
/// `Rumble`.
///
/// Neither is media, so the media receiver never sees them; this opener uses
/// the same session key and a stateless open. No replay window is needed: an
/// ack only says "the contiguous run reaches this sequence", and
/// [`InputQueue::acknowledge`] never moves backwards, while a rumble command
/// carries its own ttl and a duplicate only refreshes it.
#[derive(Debug)]
pub(crate) struct ControlOpener {
    cipher: MediaCipher,
    session_id: u32,
}

impl ControlOpener {
    /// Builds the opener when the session has media keys (only a sealed host
    /// sends acks or rumble). `None` for a plain or legacy-pinned session.
    #[must_use]
    pub(crate) fn new(
        session_id: u32,
        token: Option<&[u8; 32]>,
        nonce: Option<&[u8; oyna_transport::SESSION_NONCE_LEN]>,
    ) -> Option<Self> {
        let token = token?;
        let cipher = match nonce {
            Some(nonce) => MediaCipher::from_session(token, nonce),
            None => MediaCipher::from_token(token),
        }
        .ok()?;
        Some(Self { cipher, session_id })
    }

    /// The packet type of a sealed datagram, from its clear header.
    ///
    /// Only a datagram this names is decrypted, so media never pays for a
    /// second authentication.
    #[must_use]
    pub(crate) fn packet_type(datagram: &[u8]) -> Option<PacketType> {
        PacketHeader::parse(datagram)
            .ok()
            .map(|(header, _)| header.packet_type)
    }

    /// Whether this clear header looks like an ack at all.
    #[must_use]
    pub(crate) fn looks_like_ack(datagram: &[u8]) -> bool {
        Self::packet_type(datagram) == Some(PacketType::InputAck)
    }

    /// Whether this clear header looks like a rumble command.
    #[must_use]
    pub(crate) fn looks_like_rumble(datagram: &[u8]) -> bool {
        Self::packet_type(datagram) == Some(PacketType::Rumble)
    }

    /// Authenticates and decodes one datagram. `None` for a tampered,
    /// unauthenticated or malformed ack.
    #[must_use]
    pub(crate) fn open(&self, datagram: &[u8]) -> Option<InputAck> {
        let (header, payload) = self.open_any(datagram)?;
        if header != PacketType::InputAck {
            return None;
        }
        InputAck::decode(&payload).ok()
    }

    /// Authenticates and decodes one rumble command. `None` for a tampered,
    /// unauthenticated or malformed command.
    #[must_use]
    pub(crate) fn open_rumble(&self, datagram: &[u8]) -> Option<Rumble> {
        let (header, payload) = self.open_any(datagram)?;
        if header != PacketType::Rumble {
            return None;
        }
        Rumble::decode(&payload).ok()
    }

    /// Authenticates one datagram and returns its type and payload.
    fn open_any(&self, datagram: &[u8]) -> Option<(PacketType, Vec<u8>)> {
        let (_, plain) = self.cipher.open(self.session_id, datagram).ok()?;
        let (header, payload) = PacketHeader::parse(&plain).ok()?;
        Some((header.packet_type, payload.to_vec()))
    }
}

/// The legacy packet for a request, for a fallback or a host without
/// `udpInput`. `None` for a request the legacy path cannot carry.
pub(crate) fn legacy_packet(request: InputRequest) -> Option<Vec<u8>> {
    request.legacy_packet()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::input::PointerEvent;

    fn key(down: bool, keysym: u32) -> InputRequest {
        InputRequest::Key { down, keysym }
    }

    fn decode(payload: &[u8]) -> Vec<(u32, InputEvent)> {
        InputBatch::decode(payload).expect("batch").events
    }

    #[test]
    fn sequences_start_at_zero_and_share_one_counter() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        let first = queue.accept(key(true, 0x61), now);
        assert_eq!(
            decode(first.datagram.as_ref().unwrap()),
            vec![(
                0,
                InputEvent::Key {
                    keysym: 0x61,
                    hid_usage: 0,
                    down: true
                }
            )]
        );
        let second = queue.accept(key(false, 0x61), now);
        let events = decode(second.datagram.as_ref().unwrap());
        // The datagram carries every unacknowledged event, so the first is
        // repeated until the host acknowledges it; the release is sequence 1.
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].0, 1);
    }

    #[test]
    fn a_datagram_repeats_unacknowledged_events_and_stops_after_the_ack() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        for seq in 0..3 {
            queue.accept(key(true, 0x61 + seq), now);
        }
        let payload = queue
            .accept(key(false, 0x64), now)
            .datagram
            .expect("datagram");
        assert_eq!(decode(&payload).len(), 4, "every unacknowledged event");
        queue.acknowledge(2);
        assert_eq!(queue.pending(), 1);
        let payload = queue
            .accept(key(false, 0x65), now)
            .datagram
            .expect("datagram");
        let events = decode(&payload);
        assert_eq!(events.first().map(|(seq, _)| *seq), Some(3));
        assert_eq!(events.len(), 2, "only what is still unacknowledged");
    }

    #[test]
    fn a_move_within_a_millisecond_costs_one_sequence_and_uses_the_newest_position() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(InputRequest::Pointer(PointerEvent::moved(10, 10)), now);
        let later = now + Duration::from_micros(200);
        // Coalesced: no new sequence yet.
        let coalesced = queue.accept(InputRequest::Pointer(PointerEvent::moved(20, 20)), later);
        assert_eq!(coalesced.sequenced, 0);
        assert!(queue.has_pending_move());
        let flushed = queue
            .flush_coalesced(now + POINTER_COALESCE)
            .expect("the move goes out when its window closes");
        let events = decode(&flushed);
        // Sequence 0 (the first move) is still unacknowledged and was replaced
        // by the newest position; sequence 1 is the coalesced move itself.
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[1].1,
            InputEvent::Pointer {
                stream_id: 0,
                x: 20,
                y: 20,
                buttons: 0
            }
        );
        assert_eq!(events[0].0, 0);
        assert_eq!(events[1].0, 1);
        for (_, event) in events {
            assert_eq!(
                event,
                InputEvent::Pointer {
                    stream_id: 0,
                    x: 20,
                    y: 20,
                    buttons: 0
                },
                "no stale position is ever sent"
            );
        }
    }

    #[test]
    fn a_click_keeps_its_own_mask_even_when_a_later_move_arrives() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(InputRequest::Pointer(PointerEvent::moved(10, 10)), now);
        queue.accept(
            InputRequest::Pointer(PointerEvent::button(10, 10, 1, true)),
            now,
        );
        // Spaced past the coalescing window so each move is its own sequence.
        let moved = now + Duration::from_millis(2);
        queue.accept(
            InputRequest::Pointer(PointerEvent::moved(40, 40).with_buttons(1)),
            moved,
        );
        let payload = queue
            .accept(
                InputRequest::Pointer(PointerEvent::moved(50, 50).with_buttons(1)),
                now + Duration::from_millis(4),
            )
            .datagram
            .expect("datagram");
        let events = decode(&payload);
        let masks: Vec<u8> = events
            .iter()
            .filter_map(|(_, event)| match event {
                InputEvent::Pointer { buttons, .. } => Some(*buttons),
                _ => None,
            })
            .collect();
        assert_eq!(
            masks,
            vec![0, 1, 1, 1],
            "the press survives the moves and is never replayed early"
        );
        // The two outstanding moves borrow the newest position.
        let positions: Vec<(u16, u16)> = events
            .iter()
            .filter_map(|(_, event)| match event {
                InputEvent::Pointer { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .collect();
        // Every outstanding move borrows the newest position; the click keeps
        // where it happened.
        assert_eq!(positions, vec![(50, 50), (10, 10), (50, 50), (50, 50)]);
    }

    #[test]
    fn an_unacknowledged_event_is_mirrored_after_forty_milliseconds_once() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(key(true, 0x61), now);
        assert_eq!(
            queue.mirrors_due(now + Duration::from_millis(39)),
            Vec::<u32>::new()
        );
        let due = queue.mirrors_due(now + MIRROR_AFTER);
        assert_eq!(due, vec![0]);
        let payload = queue.mark_mirrored(0).expect("one-event batch");
        assert_eq!(
            decode(&payload),
            vec![(
                0,
                InputEvent::Key {
                    keysym: 0x61,
                    hid_usage: 0,
                    down: true
                }
            )]
        );
        assert_eq!(
            queue.mirrors_due(now + Duration::from_secs(1)),
            Vec::<u32>::new()
        );
        // The mirror is not repeated, and the datagram no longer carries it.
        queue.accept(key(false, 0x61), now + Duration::from_secs(1));
        let payload = queue
            .accept(key(true, 0x62), now + Duration::from_secs(1))
            .datagram
            .expect("datagram");
        let seqs: Vec<u32> = decode(&payload).into_iter().map(|(seq, _)| seq).collect();
        assert_eq!(seqs, vec![1, 2]);
        // And an ack covering it clears both the window and the mirror state.
        queue.acknowledge(2);
        assert_eq!(queue.pending(), 0);
        assert_eq!(queue.acked(), Some(2));
    }

    #[test]
    fn a_window_over_the_batch_cap_pushes_the_oldest_events_to_the_mirror() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        let mut forced = Vec::new();
        for index in 0..(MAX_INPUT_BATCH + 3) {
            let accepted = queue.accept(key(true, u32::try_from(index).unwrap()), now);
            forced.extend(accepted.forced);
        }
        assert_eq!(
            forced.len(),
            3,
            "three events had to leave the datagram window"
        );
        assert_eq!(queue.unmirrored_count(), MAX_INPUT_BATCH);
        assert_eq!(forced[0].0, 0);
        assert_eq!(forced[1].0, 1);
        assert_eq!(forced[2].0, 2);
        // A full window still encodes into one legal datagram. The new event
        // pushes the window to 65, so sequence 3 is forced out as well.
        let payload = queue.accept(key(false, 0), now).datagram.expect("datagram");
        let events = decode(&payload);
        assert_eq!(events.len(), MAX_INPUT_BATCH);
        assert_eq!(events[0].0, 4);
    }

    #[test]
    fn an_ack_never_moves_backwards_and_stale_acks_are_harmless() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(key(true, 1), now);
        queue.accept(key(false, 1), now);
        queue.acknowledge(1);
        queue.acknowledge(0);
        assert_eq!(queue.acked(), Some(1));
        assert_eq!(queue.pending(), 0);
    }

    #[test]
    fn coalescing_never_drops_a_click_that_arrives_inside_the_window() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(InputRequest::Pointer(PointerEvent::moved(1, 1)), now);
        queue.accept(InputRequest::Pointer(PointerEvent::moved(2, 2)), now);
        // The click orders after the waiting move and must be sequenced after it.
        let accepted = queue.accept(
            InputRequest::Pointer(PointerEvent::button(3, 3, 1, true)),
            now,
        );
        assert_eq!(accepted.sequenced, 2, "the move and the click");
        let events = decode(accepted.datagram.as_ref().expect("datagram"));
        let seqs: Vec<u32> = events.iter().map(|(seq, _)| *seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
        assert_eq!(
            events.last().map(|(_, event)| *event),
            Some(InputEvent::Pointer {
                stream_id: 0,
                x: 3,
                y: 3,
                buttons: 1
            })
        );
    }

    #[test]
    fn a_scroll_sends_one_pointer_then_the_deltas() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(InputRequest::Pointer(PointerEvent::moved(5, 6)), now);
        let accepted = queue.accept(
            InputRequest::Pointer(PointerEvent::scroll(5, 6, 0, -2, 120)),
            now,
        );
        let events = decode(accepted.datagram.as_ref().expect("datagram"));
        assert_eq!(
            events.last().map(|(_, event)| *event),
            Some(InputEvent::Scroll {
                stream_id: 0,
                dx: -2,
                dy: 120,
                precise: false
            })
        );
        // The pointer part was skipped: the host already has (5, 6, 0).
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn a_control_opener_rejects_tampered_and_plaintext_datagrams() {
        use oyna_transport::{MediaCipher, PacketHeader, PacketType, SESSION_NONCE_LEN};
        let token = [7u8; 32];
        let nonce = [3u8; SESSION_NONCE_LEN];
        let session_id = 41u32;
        let opener = ControlOpener::new(session_id, Some(&token), Some(&nonce)).expect("opener");
        let host = MediaCipher::from_session(&token, &nonce).expect("host cipher");
        let header = PacketHeader {
            packet_type: PacketType::InputAck,
            flags: 0,
            session_id,
            sequence: 999,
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
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        };
        let plain = header.encode(&999u32.to_be_bytes()).expect("header");
        let sealed = host.seal(session_id, 7, &plain).expect("seal");
        assert!(ControlOpener::looks_like_ack(&sealed));
        let ack = opener.open(&sealed).expect("authentic ack");
        assert_eq!(ack.highest_contiguous_seq, 999);

        // A bit flip anywhere fails authentication.
        let mut tampered = sealed.clone();
        tampered[20] ^= 1;
        assert!(opener.open(&tampered).is_none());
        // A plaintext ack is refused (plan 13 rule 1).
        assert!(opener.open(&plain).is_none());
        // A sealed datagram of another type is not an ack.
        let mut video = header;
        video.packet_type = PacketType::Video;
        let sealed_video = host
            .seal(session_id, 8, &video.encode(&[1, 2, 3, 4]).expect("header"))
            .expect("seal");
        assert!(!ControlOpener::looks_like_ack(&sealed_video));
        assert!(opener.open(&sealed_video).is_none());
    }

    #[test]
    fn a_control_opener_opens_a_sealed_rumble_command() {
        use oyna_protocol::gamepad::RUMBLE_TTL_MS;
        use oyna_transport::{MediaCipher, PacketHeader, PacketType, SESSION_NONCE_LEN};
        let token = [9u8; 32];
        let nonce = [4u8; SESSION_NONCE_LEN];
        let session_id = 12u32;
        let opener = ControlOpener::new(session_id, Some(&token), Some(&nonce)).expect("opener");
        let host = MediaCipher::from_session(&token, &nonce).expect("host cipher");
        let command = Rumble {
            pad: 2,
            low: 40_000,
            high: 1_000,
            ttl_ms: RUMBLE_TTL_MS,
        };
        let payload = command.encode();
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
            payload_len: u16::try_from(payload.len()).unwrap(),
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        };
        let plain = header.encode(&payload).expect("header");
        let sealed = host.seal(session_id, 3, &plain).expect("seal");
        assert!(ControlOpener::looks_like_rumble(&sealed));
        assert!(!ControlOpener::looks_like_ack(&sealed));
        assert_eq!(opener.open_rumble(&sealed), Some(command));
        // A rumble datagram is not an ack, and a tampered one is neither.
        assert!(opener.open(&sealed).is_none());
        let mut tampered = sealed.clone();
        tampered[20] ^= 1;
        assert!(opener.open_rumble(&tampered).is_none());
    }

    #[test]
    fn a_relative_total_replaces_every_outstanding_one() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(
            InputRequest::Relative {
                total_dx: 10,
                total_dy: 0,
                buttons: 0,
            },
            now,
        );
        queue.accept(
            InputRequest::Relative {
                total_dx: 25,
                total_dy: -4,
                buttons: 0,
            },
            now,
        );
        let payload = queue
            .accept(
                InputRequest::Relative {
                    total_dx: 40,
                    total_dy: -4,
                    buttons: 0,
                },
                now,
            )
            .datagram
            .expect("datagram");
        let events = decode(&payload);
        assert_eq!(events.len(), 3, "the sequence stays contiguous");
        for (_, event) in &events {
            assert_eq!(
                *event,
                InputEvent::Relative {
                    stream_id: 0,
                    total_dx: 40,
                    total_dy: -4,
                    buttons: 0
                },
                "only the newest total is ever sent"
            );
        }
    }

    #[test]
    fn a_repeated_relative_total_costs_no_sequence() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        let accepted = queue.accept(
            InputRequest::Relative {
                total_dx: 5,
                total_dy: 5,
                buttons: 0,
            },
            now,
        );
        assert_eq!(accepted.sequenced, 1);
        let repeated = queue.accept(
            InputRequest::Relative {
                total_dx: 5,
                total_dy: 5,
                buttons: 0,
            },
            now,
        );
        assert_eq!(repeated.sequenced, 0);
        assert!(repeated.datagram.is_none());
    }

    #[test]
    fn a_click_at_an_unchanged_total_is_still_injected() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        queue.accept(
            InputRequest::Relative {
                total_dx: 7,
                total_dy: 7,
                buttons: 0,
            },
            now,
        );
        let accepted = queue.accept(
            InputRequest::Relative {
                total_dx: 7,
                total_dy: 7,
                buttons: 1,
            },
            now,
        );
        let events = decode(accepted.datagram.as_ref().expect("datagram"));
        assert_eq!(
            events.last().map(|(_, event)| *event),
            Some(InputEvent::Relative {
                stream_id: 0,
                total_dx: 7,
                total_dy: 7,
                buttons: 1
            }),
            "the press carries the new mask at the unchanged total"
        );
        // The release is the next event, and the totals did not move.
        let released = queue.accept(
            InputRequest::Relative {
                total_dx: 7,
                total_dy: 7,
                buttons: 0,
            },
            now,
        );
        let events = decode(released.datagram.as_ref().expect("datagram"));
        assert_eq!(
            events.last().map(|(_, event)| *event),
            Some(InputEvent::Relative {
                stream_id: 0,
                total_dx: 7,
                total_dy: 7,
                buttons: 0
            }),
            "the release is its own event too"
        );
        // A press and a release inside one window both survive: neither is
        // replaceable, so the click is never replaced away.
        assert_eq!(events.len(), 3, "the move, the press and the release");
    }

    #[test]
    fn a_pad_snapshot_replaces_the_older_one_for_that_pad_only() {
        use oyna_protocol::gamepad::{PAD_A, PAD_B};
        let mut queue = InputQueue::new();
        let now = Instant::now();
        let first = GamepadState {
            buttons: PAD_A,
            ..GamepadState::neutral(0)
        };
        let second = GamepadState {
            buttons: PAD_B,
            ..GamepadState::neutral(0)
        };
        let other = GamepadState {
            buttons: PAD_A,
            ..GamepadState::neutral(1)
        };
        queue.accept(InputRequest::Gamepad(first), now);
        queue.accept(InputRequest::Gamepad(other), now);
        let payload = queue
            .accept(InputRequest::Gamepad(second), now)
            .datagram
            .expect("datagram");
        let events = decode(&payload);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[0].1,
            InputEvent::Gamepad { state: second },
            "the newest snapshot for pad 0"
        );
        assert_eq!(
            events[1].1,
            InputEvent::Gamepad { state: other },
            "pad 1 keeps its own snapshot"
        );
        assert_eq!(events[2].1, InputEvent::Gamepad { state: second });
    }

    #[test]
    fn a_pad_snapshot_is_mirrored_on_tcp_like_any_other_event() {
        let mut queue = InputQueue::new();
        let now = Instant::now();
        let state = GamepadState {
            buttons: oyna_protocol::gamepad::PAD_A,
            ..GamepadState::neutral(0)
        };
        queue.accept(InputRequest::Gamepad(state), now);
        assert_eq!(queue.mirrors_due(now + MIRROR_AFTER), vec![0]);
        let payload = queue.mark_mirrored(0).expect("one-event batch");
        assert_eq!(decode(&payload), vec![(0, InputEvent::Gamepad { state })]);
    }
}
