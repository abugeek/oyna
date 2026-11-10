//! Input that arrives on two paths, out of order, possibly twice (plan 10 M2).
//!
//! A viewer sends each input event with one `seq u32` on the unreliable OYN2
//! path (`InputBatch`), and mirrors anything the host has not acknowledged
//! after 40 ms on OYN1 type 28 with the same sequence. Either copy can arrive
//! first, be lost, be duplicated, or be reordered, so the host needs one
//! authority: this module.
//!
//! Rules (from the plan):
//! - Events are applied **strictly in sequence order**, once.
//! - The viewer's first event of a session is sequence 0.
//! - A gap is normal for a few milliseconds; after one second it means the
//!   events are gone, so every held key and button is released and the
//!   sequencer jumps to the oldest event it still holds (a key down whose
//!   release was lost must never stay pressed).
//! - The highest contiguous applied sequence is acknowledged at most every
//!   5 ms while input flows.
//!
//! The pointer/button/scroll mapping is VNC's button mask (1 left, 2 middle,
//! 4 right), which is what [`crate::InputSink`] takes.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use oyna_protocol::GamepadState;
use oyna_protocol::input_udp::InputEvent;

use crate::InputSink;

/// How long a missing sequence is allowed to block later events.
pub const GAP_RELEASE_AFTER: Duration = Duration::from_secs(1);
/// How long a held button may go without a pointer event before the host
/// releases it.
///
/// A viewer that stops sending mid-drag — its window closed, the app was
/// killed, or the release was never transmitted — would otherwise leave the
/// button latched, and every later click would arrive as a drag. Five seconds
/// is long enough that a deliberate pause mid-drag is not mistaken for a
/// dropped viewer.
pub const STUCK_BUTTON_TIMEOUT: Duration = Duration::from_secs(5);
/// Shortest interval between two acknowledgements.
pub const ACK_INTERVAL: Duration = Duration::from_millis(5);
/// Most events held while waiting for a missing one. The viewer's window is
/// 64; anything beyond this is a peer that will never catch up.
pub const MAX_PENDING: usize = 1024;
/// Largest single relative step handed to the injector. A bigger total delta is
/// split into several calls, because `relative_pointer` takes `i16`.
const MAX_RELATIVE_STEP: i32 = i16::MAX as i32;

/// What one accepted batch produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// Events ready to apply, in sequence order.
    pub events: Vec<InputEvent>,
    /// The gap expired: release everything the host still holds first.
    pub released: bool,
    /// The highest sequence actually applied by this call, for the
    /// input-to-photon tag (Phase 3 plan 14 M7). `None` when nothing was.
    pub highest_seq: Option<u32>,
}

/// Orders, de-duplicates and acknowledges input from both paths.
#[derive(Debug)]
pub struct InputPipeline {
    /// Next sequence expected. The first event of a session is 0.
    next: u32,
    /// Events received ahead of a gap.
    pending: BTreeMap<u32, InputEvent>,
    /// When the oldest gap was first seen.
    gap_since: Option<Instant>,
    /// The last acknowledged sequence, and when.
    last_ack: Option<u32>,
    last_ack_at: Option<Instant>,
    /// Pointer state the sink does not remember, for button-only events.
    position: (u16, u16),
    buttons: u8,
    /// When the last pointer event arrived, for the stuck-button watchdog.
    last_pointer_at: Option<Instant>,
    /// Last applied running total per display stream (Phase 3 plan 03).
    ///
    /// The viewer counts every pixel it has ever sent; the host injects
    /// `total - last_applied`. A lost datagram therefore loses nothing, and a
    /// duplicate or a reorder injects nothing because the sequencer never
    /// applies an older sequence.
    relative_totals: BTreeMap<u8, (i32, i32)>,
    /// Counters for logs.
    pub applied: u64,
    pub duplicates: u64,
    pub stale: u64,
    pub gaps_released: u64,
    pub foreign_stream_events: u64,
    /// Relative events whose total had not moved, so nothing was injected.
    pub relative_noops: u64,
}

impl Default for InputPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl InputPipeline {
    #[must_use]
    pub fn new() -> Self {
        Self {
            next: 0,
            pending: BTreeMap::new(),
            gap_since: None,
            last_ack: None,
            last_ack_at: None,
            position: (0, 0),
            buttons: 0,
            last_pointer_at: None,
            relative_totals: BTreeMap::new(),
            applied: 0,
            duplicates: 0,
            stale: 0,
            gaps_released: 0,
            foreign_stream_events: 0,
            relative_noops: 0,
        }
    }

    /// Takes events from either path and returns the ones to apply now.
    ///
    /// Sequence numbers below `next` are stale; a duplicate of a held future
    /// event is ignored (the first copy wins, which is the same event either
    /// way).
    pub fn accept(&mut self, events: &[(u32, InputEvent)], now: Instant) -> Applied {
        let mut out = Applied::default();
        for &(seq, event) in events {
            if seq < self.next {
                self.stale = self.stale.saturating_add(1);
                continue;
            }
            match self.pending.get(&seq) {
                Some(existing) if *existing == event => {
                    self.duplicates = self.duplicates.saturating_add(1);
                }
                Some(_) => {
                    // Two different events under one sequence: a bug or an
                    // attacker. Keep the first; never apply both.
                    self.duplicates = self.duplicates.saturating_add(1);
                }
                None => {
                    self.pending.insert(seq, event);
                }
            }
        }

        if self.pending.len() > MAX_PENDING {
            // A peer that never retransmits the missing sequence would pin
            // memory. Drop the held events, release, and start from the
            // oldest we still have.
            if let Some(&oldest) = self.pending.keys().next() {
                self.pending = self.pending.split_off(&oldest);
                self.next = oldest;
                self.gap_since = None;
                self.gaps_released = self.gaps_released.saturating_add(1);
                out.released = true;
            }
        }

        if let Some(&lowest) = self.pending.keys().next() {
            if lowest > self.next {
                let since = *self.gap_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= GAP_RELEASE_AFTER {
                    // The missing events are not coming. Keep every held key
                    // safe by releasing, then treat the oldest held event as
                    // the new starting point.
                    let held = self.pending.split_off(&lowest);
                    self.pending = held;
                    self.next = lowest;
                    self.gap_since = None;
                    self.gaps_released = self.gaps_released.saturating_add(1);
                    out.released = true;
                }
            } else {
                self.gap_since = None;
            }
        } else {
            self.gap_since = None;
        }

        while let Some(event) = self.pending.remove(&self.next) {
            out.highest_seq = Some(self.next);
            self.next = self.next.wrapping_add(1);
            self.applied = self.applied.saturating_add(1);
            out.events.push(event);
        }
        out
    }

    /// Applies one event to the host's injector, keeping the button mask and
    /// position for button-only events.
    ///
    /// Events for a display stream other than 0 are counted and skipped:
    /// per-stream input routing is plan 16 MD3, and applying coordinates from
    /// another display to the primary would click the wrong place.
    ///
    /// A gamepad snapshot is returned instead of applied: the pad slots are a
    /// host-wide resource behind their own lock, and taking that lock inside
    /// this one would nest two mutexes for no reason.
    pub fn apply(&mut self, sink: &mut dyn InputSink, event: InputEvent) -> Option<GamepadState> {
        match event {
            InputEvent::Pointer {
                stream_id,
                x,
                y,
                buttons,
            } => {
                if stream_id != 0 {
                    self.foreign_stream_events = self.foreign_stream_events.saturating_add(1);
                    return None;
                }
                self.position = (x, y);
                self.buttons = buttons;
                sink.pointer(buttons, x, y);
            }
            InputEvent::Button {
                stream_id,
                button,
                down,
            } => {
                if stream_id != 0 {
                    self.foreign_stream_events = self.foreign_stream_events.saturating_add(1);
                    return None;
                }
                let bit = match button {
                    0 => 1,
                    1 => 4,
                    2 => 2,
                    _ => return None,
                };
                if down {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
                let (x, y) = self.position;
                sink.pointer(self.buttons, x, y);
            }
            InputEvent::Scroll {
                stream_id, dx, dy, ..
            } => {
                if stream_id != 0 {
                    self.foreign_stream_events = self.foreign_stream_events.saturating_add(1);
                    return None;
                }
                sink.scroll(dx, dy);
            }
            InputEvent::Key { keysym, down, .. } => {
                // `hid_usage` is for layout sync (plan 06), which the host does
                // not have yet; the keysym is the shared vocabulary today.
                sink.key(down, keysym);
            }
            InputEvent::Relative {
                stream_id,
                total_dx,
                total_dy,
                buttons,
            } => {
                if stream_id != 0 {
                    self.foreign_stream_events = self.foreign_stream_events.saturating_add(1);
                    return None;
                }
                let applied = self.relative_totals.entry(stream_id).or_insert((0, 0));
                // Wrapping subtraction is what makes a total that wrapped
                // around `i32` still produce the right small delta.
                let dx = total_dx.wrapping_sub(applied.0);
                let dy = total_dy.wrapping_sub(applied.1);
                *applied = (total_dx, total_dy);
                let buttons_changed = buttons != self.buttons;
                self.buttons = buttons;
                let steps = relative_steps(dx, dy);
                if steps.is_empty() {
                    if buttons_changed {
                        // The totals did not move but a button did: inject the
                        // mask change with a zero delta so a click is never
                        // lost.
                        sink.relative_pointer(buttons, 0, 0, 0, 0);
                    } else {
                        self.relative_noops = self.relative_noops.saturating_add(1);
                    }
                } else {
                    for (step_x, step_y) in steps {
                        sink.relative_pointer(buttons, step_x, step_y, 0, 0);
                    }
                }
            }
            InputEvent::Gamepad { state } => return Some(state),
        }
        None
    }

    /// The sequence to acknowledge now, if enough time has passed.
    pub fn ack_due(&mut self, now: Instant) -> Option<u32> {
        let highest = self.next.checked_sub(1)?;
        if self.last_ack == Some(highest) {
            return None;
        }
        if let Some(last) = self.last_ack_at
            && now.saturating_duration_since(last) < ACK_INTERVAL
        {
            return None;
        }
        self.last_ack = Some(highest);
        self.last_ack_at = Some(now);
        Some(highest)
    }

    /// Stamps pointer activity for the stuck-button watchdog. The mask is
    /// whatever [`Self::apply`] last recorded.
    pub fn note_pointer(&mut self, now: Instant) {
        self.last_pointer_at = Some(now);
    }

    /// Records a pointer event that bypassed [`Self::apply`] (the OYN1 path).
    pub fn note_pointer_mask(&mut self, buttons: u8, now: Instant) {
        self.buttons = buttons;
        self.last_pointer_at = Some(now);
    }

    /// True when a button is still held but no pointer event has arrived for
    /// [`STUCK_BUTTON_TIMEOUT`]: the viewer stopped sending mid-drag.
    #[must_use]
    pub fn stuck_buttons(&self, now: Instant) -> bool {
        self.buttons != 0
            && self
                .last_pointer_at
                .is_some_and(|at| now.saturating_duration_since(at) >= STUCK_BUTTON_TIMEOUT)
    }

    /// Forgets the held mask after the watchdog released it.
    pub fn clear_buttons(&mut self) {
        self.buttons = 0;
    }
}

/// Splits one relative delta into `i16`-sized injector steps.
///
/// A viewer that was away for a second can accumulate a delta far larger than
/// `i16`; the injector takes `i16`, so the motion is replayed in as few calls as
/// the range allows. A zero delta produces no steps.
fn relative_steps(dx: i32, dy: i32) -> Vec<(i16, i16)> {
    let mut out = Vec::new();
    let mut remaining_x = dx;
    let mut remaining_y = dy;
    while remaining_x != 0 || remaining_y != 0 {
        let step_x = remaining_x.clamp(-MAX_RELATIVE_STEP, MAX_RELATIVE_STEP) as i16;
        let step_y = remaining_y.clamp(-MAX_RELATIVE_STEP, MAX_RELATIVE_STEP) as i16;
        out.push((step_x, step_y));
        remaining_x -= i32::from(step_x);
        remaining_y -= i32::from(step_y);
    }
    out
}

/// Shared by the TCP session loop and the UDP poll task so both paths feed one
/// sequencer. Locking is only held for a decode-and-apply, never across an
/// `await`.
pub type SharedInput = Mutex<(Box<dyn InputSink>, InputPipeline)>;

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(x: u16) -> InputEvent {
        InputEvent::Pointer {
            stream_id: 0,
            x,
            y: 0,
            buttons: 0,
        }
    }

    #[test]
    fn applies_in_order_and_acknowledges_the_contiguous_run() {
        let mut pipeline = InputPipeline::new();
        let now = Instant::now();
        let applied = pipeline.accept(&[(0, pointer(1)), (1, pointer(2))], now);
        assert_eq!(applied.events, vec![pointer(1), pointer(2)]);
        assert!(!applied.released);
        assert_eq!(pipeline.ack_due(now), Some(1));
        assert_eq!(pipeline.ack_due(now), None, "one ack per 5 ms");
        assert_eq!(
            pipeline.ack_due(now + Duration::from_millis(6)),
            None,
            "nothing new applied"
        );
    }

    #[test]
    fn a_duplicate_on_the_other_path_is_applied_once() {
        let mut pipeline = InputPipeline::new();
        let now = Instant::now();
        let batch = [(0, pointer(1)), (1, pointer(2))];
        assert_eq!(pipeline.accept(&batch, now).events.len(), 2);
        assert_eq!(pipeline.accept(&batch, now).events, Vec::new());
        // Already applied, so the second copy is stale rather than pending.
        assert_eq!(pipeline.duplicates, 0);
        assert_eq!(pipeline.stale, 2);
        assert_eq!(pipeline.ack_due(now), Some(1));
    }

    #[test]
    fn reordering_within_a_batch_is_applied_in_sequence_order() {
        let mut pipeline = InputPipeline::new();
        let applied = pipeline.accept(&[(1, pointer(2)), (0, pointer(1))], Instant::now());
        assert_eq!(applied.events, vec![pointer(1), pointer(2)]);
    }

    #[test]
    fn a_gap_holds_later_events_until_it_arrives() {
        let mut pipeline = InputPipeline::new();
        let now = Instant::now();
        assert_eq!(pipeline.accept(&[(0, pointer(1))], now).events.len(), 1);
        // 1 is lost; 2 arrives first and must wait.
        let held = pipeline.accept(&[(2, pointer(3))], now);
        assert_eq!(held.events, Vec::new());
        assert_eq!(pipeline.ack_due(now), Some(0));
        // The mirrored copy of 1 arrives on TCP.
        let resumed = pipeline.accept(&[(1, pointer(2))], now + Duration::from_millis(20));
        assert_eq!(resumed.events, vec![pointer(2), pointer(3)]);
        assert_eq!(pipeline.ack_due(now + Duration::from_millis(30)), Some(2));
    }

    #[test]
    fn a_gap_older_than_a_second_releases_and_jumps_forward() {
        let mut pipeline = InputPipeline::new();
        let now = Instant::now();
        pipeline.accept(&[(0, pointer(1))], now);
        let held = pipeline.accept(
            &[(
                2,
                InputEvent::Key {
                    keysym: 0x61,
                    hid_usage: 4,
                    down: true,
                },
            )],
            now,
        );
        assert_eq!(held.events, Vec::new());
        let after = pipeline.accept(&[], now + Duration::from_millis(1001));
        assert!(after.released, "held keys are released before jumping");
        assert_eq!(after.events.len(), 1, "the held key is applied");
        assert_eq!(pipeline.gaps_released, 1);
        assert_eq!(pipeline.ack_due(now + Duration::from_millis(1002)), Some(2));
    }

    #[test]
    fn an_event_older_than_the_start_is_stale() {
        let mut pipeline = InputPipeline::new();
        let now = Instant::now();
        // A viewer that begins at 5 (after a resume) is served: the gap
        // expires once, then events flow.
        assert_eq!(pipeline.accept(&[(5, pointer(1))], now).events, Vec::new());
        let released = pipeline.accept(&[(6, pointer(2))], now + Duration::from_millis(1001));
        assert!(released.released);
        assert_eq!(released.events, vec![pointer(1), pointer(2)]);
        assert_eq!(
            pipeline.accept(&[(4, pointer(9))], now + Duration::from_millis(1002)),
            Applied::default()
        );
        assert_eq!(pipeline.stale, 1);
    }

    struct Sink(Vec<(u8, u16, u16)>);

    impl InputSink for Sink {
        fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
            self.0.push((buttons, x, y));
        }
        fn relative_pointer(&mut self, _: u8, _: i16, _: i16, _: i16, _: i16) {}
        fn scroll(&mut self, _: i16, _: i16) {}
        fn key(&mut self, _: bool, _: u32) {}
        fn release_all(&mut self) {}
    }

    #[test]
    fn buttons_update_the_mask_and_reuse_the_last_position() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Sink(Vec::new());
        pipeline.apply(&mut sink, pointer(10));
        pipeline.apply(
            &mut sink,
            InputEvent::Button {
                stream_id: 0,
                button: 1,
                down: true,
            },
        );
        pipeline.apply(
            &mut sink,
            InputEvent::Button {
                stream_id: 0,
                button: 1,
                down: false,
            },
        );
        assert_eq!(sink.0, vec![(0, 10, 0), (4, 10, 0), (0, 10, 0)]);
    }

    #[test]
    fn a_button_held_without_pointer_events_is_reported_stuck() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Sink(Vec::new());
        let now = Instant::now();
        pipeline.apply(
            &mut sink,
            InputEvent::Pointer {
                stream_id: 0,
                x: 10,
                y: 0,
                buttons: 1,
            },
        );
        pipeline.note_pointer(now);
        assert!(!pipeline.stuck_buttons(now), "just pressed");
        assert!(
            !pipeline
                .stuck_buttons(now + STUCK_BUTTON_TIMEOUT.saturating_sub(Duration::from_millis(1))),
            "a pause mid-drag is not a dropped viewer"
        );
        assert!(
            pipeline.stuck_buttons(now + STUCK_BUTTON_TIMEOUT),
            "no pointer event for the whole timeout"
        );
        pipeline.clear_buttons();
        assert!(
            !pipeline.stuck_buttons(now + STUCK_BUTTON_TIMEOUT),
            "released, so nothing is stuck"
        );
    }

    #[test]
    fn a_pointer_event_keeps_a_held_button_alive() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Sink(Vec::new());
        let now = Instant::now();
        pipeline.apply(
            &mut sink,
            InputEvent::Pointer {
                stream_id: 0,
                x: 10,
                y: 0,
                buttons: 1,
            },
        );
        pipeline.note_pointer(now);
        // A drag that keeps moving must never be released by the watchdog.
        pipeline.note_pointer(now + STUCK_BUTTON_TIMEOUT.saturating_sub(Duration::from_millis(1)));
        assert!(!pipeline.stuck_buttons(now + STUCK_BUTTON_TIMEOUT));
    }

    #[test]
    fn a_released_button_is_never_stuck() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Sink(Vec::new());
        let now = Instant::now();
        pipeline.apply(&mut sink, pointer(10));
        pipeline.note_pointer(now);
        assert!(!pipeline.stuck_buttons(now + STUCK_BUTTON_TIMEOUT));
    }

    struct Counting(usize);

    impl InputSink for Counting {
        fn pointer(&mut self, _: u8, _: u16, _: u16) {
            self.0 += 1;
        }
        fn relative_pointer(&mut self, _: u8, _: i16, _: i16, _: i16, _: i16) {}
        fn scroll(&mut self, _: i16, _: i16) {}
        fn key(&mut self, _: bool, _: u32) {}
        fn release_all(&mut self) {}
    }

    /// Records every relative call so the running-total rules can be asserted.
    struct Relative(Vec<(u8, i16, i16)>);

    impl InputSink for Relative {
        fn pointer(&mut self, _: u8, _: u16, _: u16) {}
        fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, _: i16, _: i16) {
            self.0.push((buttons, dx, dy));
        }
        fn scroll(&mut self, _: i16, _: i16) {}
        fn key(&mut self, _: bool, _: u32) {}
        fn release_all(&mut self) {}
    }

    fn relative_event(horizontal: i32, vertical: i32, mask: u8) -> InputEvent {
        InputEvent::Relative {
            stream_id: 0,
            total_dx: horizontal,
            total_dy: vertical,
            buttons: mask,
        }
    }

    #[test]
    fn relative_totals_inject_only_the_difference() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Relative(Vec::new());
        pipeline.apply(&mut sink, relative_event(10, 5, 0));
        pipeline.apply(&mut sink, relative_event(25, 5, 0));
        pipeline.apply(&mut sink, relative_event(25, 5, 0));
        assert_eq!(
            sink.0,
            vec![(0, 10, 5), (0, 15, 0)],
            "a repeated total injects nothing"
        );
        assert_eq!(pipeline.relative_noops, 1);
    }

    #[test]
    fn a_lost_relative_datagram_loses_no_motion() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Relative(Vec::new());
        pipeline.apply(&mut sink, relative_event(10, 0, 0));
        // The datagram carrying 20 is lost; 30 arrives next.
        pipeline.apply(&mut sink, relative_event(30, 0, 0));
        assert_eq!(sink.0, vec![(0, 10, 0), (0, 20, 0)]);
    }

    /// The motion a recording sink actually received, as one total.
    fn injected(steps: &[(u8, i16, i16)]) -> (i64, i64) {
        steps.iter().fold((0i64, 0i64), |(x, y), (_, dx, dy)| {
            (x + i64::from(*dx), y + i64::from(*dy))
        })
    }

    #[test]
    fn a_wrapped_total_still_produces_the_right_delta() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Relative(Vec::new());
        pipeline.apply(&mut sink, relative_event(i32::MAX - 4, 0, 0));
        // Five more pixels takes the total past `i32::MAX` and around to
        // `i32::MIN`; the delta is still five, not four billion.
        pipeline.apply(&mut sink, relative_event(i32::MIN, 0, 0));
        let last = sink.0.last().copied().expect("a step");
        assert_eq!(last, (0, 5, 0), "the wrap injects five pixels, not a jump");
        // And the whole run adds up to the total the viewer counted.
        assert_eq!(
            injected(&sink.0),
            (i64::from(i32::MAX - 4) + 5, 0),
            "no motion is invented or lost across the wrap"
        );
    }

    #[test]
    fn a_huge_delta_is_split_into_injector_sized_steps() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Relative(Vec::new());
        pipeline.apply(&mut sink, relative_event(70_000, -70_000, 0));
        assert_eq!(
            sink.0.len(),
            3,
            "70,000 px needs three i16 steps, not one truncated one"
        );
        assert_eq!(injected(&sink.0), (70_000, -70_000));
        assert_eq!(sink.0[0], (0, i16::MAX, -i16::MAX));
    }

    #[test]
    fn a_button_change_without_motion_is_still_injected() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Relative(Vec::new());
        pipeline.apply(&mut sink, relative_event(10, 10, 0));
        pipeline.apply(&mut sink, relative_event(10, 10, 1));
        pipeline.apply(&mut sink, relative_event(10, 10, 0));
        assert_eq!(
            sink.0,
            vec![(0, 10, 10), (1, 0, 0), (0, 0, 0)],
            "a click is never lost when the totals are equal"
        );
    }

    #[test]
    fn a_gamepad_snapshot_is_returned_for_the_pad_slots() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Counting(0);
        let state = GamepadState {
            buttons: oyna_protocol::PAD_A,
            ..GamepadState::neutral(1)
        };
        assert_eq!(
            pipeline.apply(&mut sink, InputEvent::Gamepad { state }),
            Some(state)
        );
        assert_eq!(sink.0, 0, "a pad snapshot never reaches the pointer sink");
        assert_eq!(pipeline.apply(&mut sink, pointer(1)), None);
    }

    #[test]
    fn another_displays_events_are_not_applied_to_stream_zero() {
        let mut pipeline = InputPipeline::new();
        let mut sink = Counting(0);
        pipeline.apply(
            &mut sink,
            InputEvent::Pointer {
                stream_id: 2,
                x: 1,
                y: 1,
                buttons: 1,
            },
        );
        assert_eq!(pipeline.foreign_stream_events, 1);
        assert_eq!(
            sink.0, 0,
            "another display's coordinates are not applied here"
        );
    }
}
