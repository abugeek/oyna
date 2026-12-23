//! The host's player slots: which viewer owns which virtual pad (Phase 3 plan
//! 03 M2 / 04 M1).
//!
//! Player slots are a host resource, not a session resource: two viewers on one
//! PC get slots 0 and 1, so couch co-op works and a game sees two pads. This
//! module is the one authority for that map, shared by every session through
//! [`SharedPads`].
//!
//! Rules (from the plan):
//!
//! - A viewer's pad is identified by `(viewer, pad)` where `pad` is the
//!   viewer's own index 0-7. The host maps it to a slot 0-3.
//! - The lowest free slot wins, so a single viewer always gets slot 0.
//! - A slot is freed on `PAD_DETACH`, on session end, and after
//!   [`PAD_KEEPALIVE_TIMEOUT`] without a snapshot. A viewer that vanishes with a
//!   button held therefore releases it within two seconds.
//! - A fifth pad is refused with [`PadAssignReason::NoFreeSlot`]; the viewer
//!   keeps sending nothing for it.
//! - Rumble the game asks for is queued per slot and drained by the session
//!   that owns the pad, so one viewer never receives another's rumble.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_protocol::gamepad::{
    GamepadState, MAX_PADS, PAD_SLOT_REFUSED, PadAssign, PadAssignReason, PadKind, RUMBLE_TTL_MS,
    Rumble,
};

use crate::backend::{GamepadSink, GamepadSource, RumbleCallback};

/// How long a pad may go without a snapshot before the host unplugs it.
///
/// The viewer sends a keep-alive every 50 ms, so this is 40 missed keep-alives:
/// long enough to survive a Wi-Fi hiccup, short enough that a vanished viewer
/// never leaves a button held.
pub const PAD_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the host repeats a non-zero rumble command.
pub const RUMBLE_REPEAT: Duration = Duration::from_millis(100);

/// The slot map, shared by every session on this host.
pub type SharedPads = Arc<Mutex<PadSlots>>;

/// The next viewer id.
///
/// A viewer id identifies one session, not one device: a resume is a new
/// session, so it gets a new id and the old pads expire after
/// [`PAD_KEEPALIVE_TIMEOUT`] unless the viewer re-attaches them, which the plan
/// requires it to do.
static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);

/// A fresh viewer id for one session.
#[must_use]
pub fn next_viewer_id() -> u64 {
    NEXT_VIEWER.fetch_add(1, Ordering::Relaxed)
}

/// A [`SharedPads`] backed by `source`.
///
/// The host builds this once per process: player slots are a host resource, so
/// two viewers on one PC get slots 0 and 1 rather than both getting 0.
#[must_use]
pub fn gamepads_from(source: &dyn crate::backend::GamepadSource) -> SharedPads {
    Arc::new(Mutex::new(PadSlots::open(source)))
}

/// A [`SharedPads`] for a platform with no virtual gamepad.
///
/// The Mac host uses this (G1: game mode is Windows-only), so it never
/// advertises the `gamepad` capability.
#[must_use]
pub fn no_gamepads() -> SharedPads {
    Arc::new(Mutex::new(PadSlots::none()))
}

/// One rumble command the game asked for, tagged with the slot it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotRumble {
    /// Host player slot 0-3.
    pub slot: u8,
    /// Low-frequency motor.
    pub low: u16,
    /// High-frequency motor.
    pub high: u16,
}

/// One attached pad.
#[derive(Debug, Clone, Copy)]
struct Attached {
    /// Host player slot 0-3.
    slot: u8,
    /// When the last snapshot arrived.
    last_seen: Instant,
    /// The last rumble command sent for this pad, and when.
    last_rumble: Option<(u16, u16)>,
    rumble_sent_at: Option<Instant>,
    /// The buttons in the last snapshot, so a change can be told from a repeat.
    last_buttons: u32,
    /// When the buttons last changed, and what they changed to. This is the
    /// host's own timestamp of the moment a game could first see the press
    /// (Phase 3 plan 04 M5).
    button_change: Option<(Instant, u32)>,
}

/// The host's player slots and the sink behind them.
pub struct PadSlots {
    sink: Box<dyn GamepadSink>,
    /// Whether the platform can inject pads at all. The engine advertises the
    /// `gamepad` capability only when this is true.
    available: bool,
    /// Whether a pad types and clicks ([`GamepadSource::acts_as_keyboard`]).
    acts_as_keyboard: bool,
    /// `(viewer, pad)` to the slot it owns.
    pads: BTreeMap<(u64, u8), Attached>,
    /// Rumble the sink reported, waiting for the owning session to drain it.
    rumble: Arc<Mutex<Vec<SlotRumble>>>,
    /// Counters for logs.
    pub attached: u64,
    pub refused: u64,
    pub expired: u64,
    pub unknown_updates: u64,
}

impl std::fmt::Debug for PadSlots {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PadSlots")
            .field("pads", &self.pads)
            .field("attached", &self.attached)
            .field("refused", &self.refused)
            .field("expired", &self.expired)
            .finish_non_exhaustive()
    }
}

impl PadSlots {
    /// Opens the host's one sink from `source`.
    ///
    /// The rumble callback the sink receives pushes into this map's queue, so a
    /// sink never needs to know which session owns a slot.
    #[must_use]
    pub fn open(source: &dyn GamepadSource) -> Self {
        let rumble: Arc<Mutex<Vec<SlotRumble>>> = Arc::new(Mutex::new(Vec::new()));
        let callback: RumbleCallback = {
            let rumble = Arc::clone(&rumble);
            Arc::new(move |slot, low, high| {
                if let Ok(mut queue) = rumble.lock() {
                    queue.push(SlotRumble { slot, low, high });
                }
            })
        };
        Self {
            sink: source.open(callback),
            available: source.available(),
            acts_as_keyboard: source.acts_as_keyboard(),
            pads: BTreeMap::new(),
            rumble,
            attached: 0,
            refused: 0,
            expired: 0,
            unknown_updates: 0,
        }
    }

    /// A map with no sink at all, for a platform without virtual pads.
    #[must_use]
    pub fn none() -> Self {
        Self::open(&crate::backend::NoGamepads)
    }

    /// Whether this host can inject virtual pads.
    #[must_use]
    pub const fn available(&self) -> bool {
        self.available
    }

    /// Whether a pad here types and clicks, so it needs keyboard permission.
    #[must_use]
    pub const fn acts_as_keyboard(&self) -> bool {
        self.acts_as_keyboard
    }

    /// How many pads are attached right now.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pads.len()
    }

    /// Whether no pad is attached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pads.is_empty()
    }

    /// The slot `(viewer, pad)` owns, if any.
    #[must_use]
    pub fn slot_of(&self, viewer: u64, pad: u8) -> Option<u8> {
        self.pads.get(&(viewer, pad)).map(|attached| attached.slot)
    }

    /// The viewer and pad that own `slot`, if any.
    #[must_use]
    pub fn owner_of(&self, slot: u8) -> Option<(u64, u8)> {
        self.pads
            .iter()
            .find(|(_, attached)| attached.slot == slot)
            .map(|(key, _)| *key)
    }

    /// Attaches a pad and answers the viewer.
    ///
    /// Re-attaching the same `(viewer, pad)` keeps its slot, which is what a
    /// viewer does after a resume.
    pub fn attach(
        &mut self,
        viewer: u64,
        pad: u8,
        kind: PadKind,
        name: &str,
        now: Instant,
    ) -> PadAssign {
        if let Some(attached) = self.pads.get_mut(&(viewer, pad)) {
            attached.last_seen = now;
            return PadAssign {
                pad,
                slot: attached.slot,
                reason: PadAssignReason::Assigned,
            };
        }
        let Some(slot) = self.free_slot() else {
            self.refused = self.refused.saturating_add(1);
            return PadAssign {
                pad,
                slot: PAD_SLOT_REFUSED,
                reason: PadAssignReason::NoFreeSlot,
            };
        };
        if !self.sink.attach(slot, kind, name) {
            self.refused = self.refused.saturating_add(1);
            return PadAssign {
                pad,
                slot: PAD_SLOT_REFUSED,
                reason: PadAssignReason::UnsupportedKind,
            };
        }
        self.pads.insert(
            (viewer, pad),
            Attached {
                slot,
                last_seen: now,
                last_rumble: None,
                rumble_sent_at: None,
                last_buttons: 0,
                button_change: None,
            },
        );
        self.attached = self.attached.saturating_add(1);
        PadAssign {
            pad,
            slot,
            reason: PadAssignReason::Assigned,
        }
    }

    /// Applies one snapshot. Returns `false` when the pad is not attached, so
    /// the caller can ask the viewer to re-attach.
    pub fn update(&mut self, viewer: u64, state: &GamepadState, now: Instant) -> bool {
        let Some(attached) = self.pads.get_mut(&(viewer, state.pad)) else {
            self.unknown_updates = self.unknown_updates.saturating_add(1);
            return false;
        };
        attached.last_seen = now;
        if state.buttons != attached.last_buttons {
            attached.last_buttons = state.buttons;
            attached.button_change = Some((now, state.buttons));
        }
        self.sink.update(attached.slot, state);
        true
    }

    /// When a slot last received any snapshot.
    ///
    /// The probe uses this to tell "the viewer stopped sending" from "the game
    /// did not see the press": a stale update timestamp means the fault is on
    /// the wire, not in the sink.
    #[must_use]
    pub fn last_update(&self, slot: u8) -> Option<Instant> {
        self.pads
            .values()
            .find(|attached| attached.slot == slot)
            .map(|attached| attached.last_seen)
    }

    /// When a slot's buttons last changed, and what they changed to.
    ///
    /// This is the host's own timestamp of the moment a game could first see
    /// the press: the snapshot has been applied to the sink by the time it is
    /// recorded. 13-M0's latency probe polls `XInputGetState` and compares the
    /// moment it sees the button with this, which is the part of the chain the
    /// host owns (Phase 3 plan 04 M5).
    ///
    /// A repeated snapshot does not move it: a viewer sends a keep-alive every
    /// 50 ms, and a timestamp that followed those would measure nothing.
    #[must_use]
    pub fn last_button_change(&self, slot: u8) -> Option<(Instant, u32)> {
        self.pads
            .values()
            .find(|attached| attached.slot == slot)
            .and_then(|attached| attached.button_change)
    }

    /// Detaches one pad. Returns the slot it held.
    pub fn detach(&mut self, viewer: u64, pad: u8) -> Option<u8> {
        let attached = self.pads.remove(&(viewer, pad))?;
        self.sink.detach(attached.slot);
        Some(attached.slot)
    }

    /// Detaches every pad one viewer owns, for session end.
    ///
    /// Returns the slots that were freed.
    pub fn detach_viewer(&mut self, viewer: u64) -> Vec<u8> {
        let keys: Vec<(u64, u8)> = self
            .pads
            .keys()
            .filter(|(owner, _)| *owner == viewer)
            .copied()
            .collect();
        keys.into_iter()
            .filter_map(|(owner, pad)| self.detach(owner, pad))
            .collect()
    }

    /// Unplugs every pad that has not sent a snapshot within
    /// [`PAD_KEEPALIVE_TIMEOUT`].
    ///
    /// Returns `(viewer, pad, slot)` for each one, so the caller can log it and
    /// tell the viewer.
    pub fn expire(&mut self, now: Instant) -> Vec<(u64, u8, u8)> {
        let stale: Vec<(u64, u8)> = self
            .pads
            .iter()
            .filter(|(_, attached)| {
                now.saturating_duration_since(attached.last_seen) >= PAD_KEEPALIVE_TIMEOUT
            })
            .map(|(key, _)| *key)
            .collect();
        stale
            .into_iter()
            .filter_map(|(viewer, pad)| {
                let slot = self.detach(viewer, pad)?;
                self.expired = self.expired.saturating_add(1);
                Some((viewer, pad, slot))
            })
            .collect()
    }

    /// Takes the rumble commands that belong to `viewer`, as wire messages.
    ///
    /// Commands for other viewers stay queued for their own session. A command
    /// is repeated every [`RUMBLE_REPEAT`] while it is non-zero, and a stop is
    /// sent once.
    pub fn drain_rumble(&mut self, viewer: u64, now: Instant) -> Vec<Rumble> {
        let queued: Vec<SlotRumble> = {
            let Ok(mut queue) = self.rumble.lock() else {
                return Vec::new();
            };
            let mut mine = Vec::new();
            let mut rest = Vec::new();
            for command in queue.drain(..) {
                match self.owner_of(command.slot) {
                    Some((owner, _)) if owner == viewer => mine.push(command),
                    _ => rest.push(command),
                }
            }
            *queue = rest;
            mine
        };
        let mut out = Vec::new();
        for command in queued {
            let Some((_, pad)) = self.owner_of(command.slot) else {
                continue;
            };
            let Some(attached) = self.pads.get_mut(&(viewer, pad)) else {
                continue;
            };
            attached.last_rumble = Some((command.low, command.high));
            attached.rumble_sent_at = Some(now);
            out.push(Rumble {
                pad,
                low: command.low,
                high: command.high,
                ttl_ms: RUMBLE_TTL_MS,
            });
        }
        out
    }

    /// The rumble commands that are due for a repeat, as wire messages.
    ///
    /// A non-zero command is repeated every [`RUMBLE_REPEAT`] so a lost
    /// datagram does not stop the motors early; a zero command is sent once and
    /// then forgotten.
    pub fn repeat_rumble(&mut self, viewer: u64, now: Instant) -> Vec<Rumble> {
        let mut out = Vec::new();
        for ((owner, pad), attached) in &mut self.pads {
            if *owner != viewer {
                continue;
            }
            let Some((low, high)) = attached.last_rumble else {
                continue;
            };
            if low == 0 && high == 0 {
                continue;
            }
            let due = attached
                .rumble_sent_at
                .is_none_or(|sent| now.saturating_duration_since(sent) >= RUMBLE_REPEAT);
            if !due {
                continue;
            }
            attached.rumble_sent_at = Some(now);
            out.push(Rumble {
                pad: *pad,
                low,
                high,
                ttl_ms: RUMBLE_TTL_MS,
            });
        }
        out
    }

    /// The lowest free slot, or `None` when all [`MAX_PADS`] are taken.
    fn free_slot(&self) -> Option<u8> {
        (0..MAX_PADS).find(|slot| !self.pads.values().any(|attached| attached.slot == *slot))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::gamepad::PAD_A;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A sink that records every call, so the tests can assert on the exact
    /// sequence the host produced.
    #[derive(Default)]
    struct Recording {
        calls: Arc<Mutex<Vec<String>>>,
        rumble: Arc<Mutex<Option<RumbleCallback>>>,
        refuse: bool,
    }

    impl std::fmt::Debug for Recording {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("Recording")
                .field("refuse", &self.refuse)
                .finish_non_exhaustive()
        }
    }

    impl GamepadSource for Recording {
        fn open(&self, rumble: RumbleCallback) -> Box<dyn GamepadSink> {
            *self.rumble.lock().unwrap() = Some(rumble);
            Box::new(RecordingSink {
                calls: Arc::clone(&self.calls),
                refuse: self.refuse,
            })
        }
    }

    struct RecordingSink {
        calls: Arc<Mutex<Vec<String>>>,
        refuse: bool,
    }

    impl GamepadSink for RecordingSink {
        fn attach(&mut self, slot: u8, kind: PadKind, name: &str) -> bool {
            if self.refuse {
                return false;
            }
            self.calls
                .lock()
                .unwrap()
                .push(format!("attach {slot} {kind:?} {name}"));
            true
        }

        fn update(&mut self, slot: u8, state: &GamepadState) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("update {slot} {:#x}", state.buttons));
        }

        fn detach(&mut self, slot: u8) {
            self.calls.lock().unwrap().push(format!("detach {slot}"));
        }
    }

    fn recording() -> (Recording, PadSlots) {
        let source = Recording::default();
        let pads = PadSlots::open(&source);
        (source, pads)
    }

    fn state(pad: u8, buttons: u32) -> GamepadState {
        GamepadState {
            buttons,
            ..GamepadState::neutral(pad)
        }
    }

    #[test]
    fn the_lowest_free_slot_wins_and_a_fifth_pad_is_refused() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        for pad in 0..MAX_PADS {
            let assign = pads.attach(1, pad, PadKind::Xbox, "pad", now);
            assert_eq!(assign.slot, pad, "pad {pad} gets slot {pad}");
            assert_eq!(assign.reason, PadAssignReason::Assigned);
        }
        let refused = pads.attach(1, MAX_PADS, PadKind::Xbox, "pad", now);
        assert_eq!(refused.slot, PAD_SLOT_REFUSED);
        assert_eq!(refused.reason, PadAssignReason::NoFreeSlot);
        assert_eq!(pads.len(), usize::from(MAX_PADS));
        assert_eq!(pads.refused, 1);
    }

    #[test]
    fn a_second_viewer_gets_the_next_slot_not_slot_zero() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        assert_eq!(pads.attach(1, 0, PadKind::Xbox, "a", now).slot, 0);
        assert_eq!(pads.attach(2, 0, PadKind::PlayStation, "b", now).slot, 1);
        assert_eq!(pads.owner_of(0), Some((1, 0)));
        assert_eq!(pads.owner_of(1), Some((2, 0)));
    }

    #[test]
    fn re_attaching_keeps_the_slot() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        assert_eq!(pads.attach(1, 0, PadKind::Xbox, "a", now).slot, 0);
        assert_eq!(pads.attach(2, 0, PadKind::Xbox, "b", now).slot, 1);
        // A resume re-attaches the same pad and must not take a new slot.
        assert_eq!(pads.attach(1, 0, PadKind::Xbox, "a", now).slot, 0);
        assert_eq!(pads.len(), 2);
        assert_eq!(pads.attached, 2);
    }

    #[test]
    fn a_sink_that_refuses_is_reported_as_unsupported() {
        let source = Recording {
            refuse: true,
            ..Recording::default()
        };
        let mut pads = PadSlots::open(&source);
        let assign = pads.attach(1, 0, PadKind::Xbox, "a", Instant::now());
        assert_eq!(assign.slot, PAD_SLOT_REFUSED);
        assert_eq!(assign.reason, PadAssignReason::UnsupportedKind);
        assert!(pads.is_empty());
    }

    #[test]
    fn snapshots_reach_the_sink_and_an_unknown_pad_is_reported() {
        let (source, mut pads) = recording();
        let now = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        assert!(pads.update(1, &state(0, 0x1000), now));
        assert!(
            !pads.update(1, &state(3, 0x1000), now),
            "pad 3 is not attached"
        );
        assert_eq!(pads.unknown_updates, 1);
        assert_eq!(
            source.calls.lock().unwrap().as_slice(),
            ["attach 0 Xbox a", "update 0 0x1000"]
        );
    }

    /// Phase 3 plan 04 M5: the host timestamps the moment a game could first
    /// see a press, so 13-M0 can measure the part of the chain the host owns.
    #[test]
    fn a_button_change_is_timestamped_and_a_repeat_is_not() {
        let (_source, mut pads) = recording();
        let start = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", start);
        assert_eq!(pads.last_button_change(0), None, "nothing pressed yet");

        let pressed = start + Duration::from_millis(10);
        assert!(pads.update(1, &state(0, PAD_A), pressed));
        assert_eq!(pads.last_button_change(0), Some((pressed, PAD_A)));

        // A keep-alive repeats the same buttons; it must not move the stamp,
        // or the probe would measure the keep-alive interval instead.
        let keep_alive = start + Duration::from_millis(60);
        assert!(pads.update(1, &state(0, PAD_A), keep_alive));
        assert_eq!(pads.last_button_change(0), Some((pressed, PAD_A)));

        let released = start + Duration::from_millis(120);
        assert!(pads.update(1, &state(0, 0), released));
        assert_eq!(pads.last_button_change(0), Some((released, 0)));
        // Every snapshot moves the update stamp, including the keep-alive: the
        // probe needs to tell a silent viewer from a slow sink.
        assert_eq!(pads.last_update(0), Some(released));
    }

    #[test]
    fn a_slot_that_was_never_attached_has_no_button_change() {
        let (_source, pads) = recording();
        assert_eq!(pads.last_button_change(0), None);
    }

    #[test]
    fn a_pad_that_stops_sending_is_unplugged_after_two_seconds() {
        let (source, mut pads) = recording();
        let now = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        // Keep-alives keep it alive.
        assert_eq!(pads.expire(now + Duration::from_millis(1_900)), Vec::new());
        pads.update(1, &state(0, 0), now + Duration::from_millis(1_900));
        assert_eq!(pads.expire(now + Duration::from_millis(3_800)), Vec::new());
        // Then it stops.
        let expired = pads.expire(now + Duration::from_millis(3_900));
        assert_eq!(expired, vec![(1, 0, 0)]);
        assert!(pads.is_empty());
        assert_eq!(pads.expired, 1);
        assert_eq!(
            source.calls.lock().unwrap().last().map(String::as_str),
            Some("detach 0")
        );
    }

    #[test]
    fn detaching_a_viewer_frees_every_slot_it_held() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        pads.attach(1, 1, PadKind::Xbox, "b", now);
        pads.attach(2, 0, PadKind::Xbox, "c", now);
        let mut freed = pads.detach_viewer(1);
        freed.sort_unstable();
        assert_eq!(freed, vec![0, 1]);
        assert_eq!(pads.len(), 1);
        assert_eq!(pads.owner_of(2), Some((2, 0)));
    }

    #[test]
    fn rumble_reaches_only_the_viewer_that_owns_the_pad() {
        let (source, mut pads) = recording();
        let now = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        pads.attach(2, 0, PadKind::Xbox, "b", now);
        let callback = source.rumble.lock().unwrap().clone().expect("callback");
        // The game rumbles slot 1, which belongs to viewer 2.
        callback(1, 0x8000, 0);
        assert_eq!(pads.drain_rumble(1, now), Vec::new(), "not viewer 1's pad");
        let mine = pads.drain_rumble(2, now);
        assert_eq!(
            mine,
            vec![Rumble {
                pad: 0,
                low: 0x8000,
                high: 0,
                ttl_ms: RUMBLE_TTL_MS,
            }]
        );
        // Drained once.
        assert_eq!(pads.drain_rumble(2, now), Vec::new());
    }

    #[test]
    fn a_non_zero_rumble_is_repeated_and_a_stop_is_not() {
        let (source, mut pads) = recording();
        let now = Instant::now();
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        let callback = source.rumble.lock().unwrap().clone().expect("callback");
        callback(0, 0x4000, 0x2000);
        assert_eq!(pads.drain_rumble(1, now).len(), 1);
        // Not due yet.
        assert_eq!(
            pads.repeat_rumble(1, now + Duration::from_millis(50)),
            Vec::new()
        );
        // Due after the repeat interval.
        let repeated = pads.repeat_rumble(1, now + RUMBLE_REPEAT);
        assert_eq!(repeated.len(), 1);
        assert_eq!(repeated[0].low, 0x4000);
        // A stop is sent once and never repeated.
        callback(0, 0, 0);
        assert_eq!(pads.drain_rumble(1, now).len(), 1);
        assert_eq!(
            pads.repeat_rumble(1, now + RUMBLE_REPEAT * 2),
            Vec::new(),
            "a stop is not repeated"
        );
    }

    #[test]
    fn a_platform_without_pads_refuses_everything() {
        let mut pads = PadSlots::none();
        let assign = pads.attach(1, 0, PadKind::Xbox, "a", Instant::now());
        assert_eq!(assign.reason, PadAssignReason::UnsupportedKind);
        assert!(pads.is_empty());
    }

    #[test]
    fn slots_are_reused_after_a_detach() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        for pad in 0..MAX_PADS {
            pads.attach(1, pad, PadKind::Xbox, "pad", now);
        }
        assert_eq!(pads.detach(1, 1), Some(1));
        // The freed slot is the lowest free one again.
        assert_eq!(pads.attach(2, 0, PadKind::Xbox, "new", now).slot, 1);
    }

    #[test]
    fn counters_are_monotonic() {
        let (_source, mut pads) = recording();
        let now = Instant::now();
        let before = AtomicU64::new(pads.attached);
        pads.attach(1, 0, PadKind::Xbox, "a", now);
        assert!(pads.attached > before.load(Ordering::Relaxed));
    }
}
