//! Viewer-side game input: when a pad snapshot goes out, and when a rumble
//! command stops (Phase 3 plan 03 M3).
//!
//! Two pieces of policy live here, both pure state so they are unit-tested
//! without a socket or a real clock:
//!
//! - [`PadScheduler`] decides *when* a snapshot is sent. A change goes out
//!   within [`PAD_COALESCE`], an unchanged state is repeated every
//!   [`PAD_KEEPALIVE`] so a lost release heals, and a 1 kHz controller costs at
//!   most one snapshot per millisecond. The wire itself (sequencing, redundancy,
//!   the TCP mirror) belongs to [`crate::input_udp`].
//! - [`RumbleIn`] holds the motors the host asked for and the ttl that ends
//!   them, so a lost "stop" never leaves a pad buzzing.
//!
//! The mapping from a platform's controller to [`GamepadState`] is plan 05 M1;
//! this module only carries what a shell already mapped.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use oyna_protocol::gamepad::{GamepadState, PadKind, Rumble};

/// How often an unchanged pad state is repeated.
///
/// The host unplugs a pad after two seconds without a snapshot, and a lost
/// "release" is repaired by the next repeat, so this is the worst case for a
/// stuck button.
pub const PAD_KEEPALIVE: Duration = Duration::from_millis(50);

/// Fastest rate one pad's snapshot is sent at.
///
/// A high-rate controller reports at 1 kHz; coalescing to one snapshot per
/// millisecond keeps the sequence window small without losing a state.
pub const PAD_COALESCE: Duration = Duration::from_millis(1);

/// Most pads one viewer may attach (the wire's viewer-local index is 0-7).
pub const MAX_VIEWER_PADS: u8 = 8;

/// One attached pad and what the host has been told about it.
#[derive(Debug, Clone)]
struct Attached {
    kind: PadKind,
    name: String,
    /// The newest state the shell reported.
    state: GamepadState,
    /// The state last handed to the wire, or `None` before the first snapshot.
    sent: Option<GamepadState>,
    /// When the last snapshot left.
    last_sent: Option<Instant>,
}

/// The pads this viewer holds, and when each one's state is due.
///
/// A pad is identified by the viewer-local index the shell chose; the host maps
/// it to a player slot. The scheduler survives a resume (it lives in the
/// session, not the link), so a reconnected viewer re-attaches the same pads.
#[derive(Debug, Default)]
pub(crate) struct PadScheduler {
    pads: BTreeMap<u8, Attached>,
}

impl PadScheduler {
    /// A scheduler with no pads.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Records a pad the person is holding.
    ///
    /// Returns `false` for an index at or above [`MAX_VIEWER_PADS`] and for a
    /// pad that is already attached; the caller then sends no `PAD_ATTACH`.
    pub(crate) fn attach(&mut self, pad: u8, kind: PadKind, name: &str) -> bool {
        if pad >= MAX_VIEWER_PADS || self.pads.contains_key(&pad) {
            return false;
        }
        self.pads.insert(
            pad,
            Attached {
                kind,
                name: name.to_owned(),
                state: GamepadState::neutral(pad),
                sent: None,
                last_sent: None,
            },
        );
        true
    }

    /// Forgets a pad. Returns whether it was attached.
    pub(crate) fn detach(&mut self, pad: u8) -> bool {
        self.pads.remove(&pad).is_some()
    }

    /// Records one complete snapshot.
    ///
    /// Returns `false` when the pad is not attached, which is a shell bug: the
    /// snapshot is dropped rather than sent for a pad the host never heard of.
    pub(crate) fn update(&mut self, state: GamepadState) -> bool {
        let Some(attached) = self.pads.get_mut(&state.pad) else {
            return false;
        };
        attached.state = state;
        true
    }

    /// The pads to re-attach on a new link, as `(pad, kind, name)`.
    ///
    /// A resume is a new host session with an empty slot map, so the viewer
    /// repeats every `PAD_ATTACH` and the host rebuilds the same slots.
    #[must_use]
    pub(crate) fn attached(&self) -> Vec<(u8, PadKind, String)> {
        self.pads
            .iter()
            .map(|(&pad, attached)| (pad, attached.kind, attached.name.clone()))
            .collect()
    }

    /// Forces the next snapshot of every pad, for a link that just started.
    pub(crate) fn reset_sent(&mut self) {
        for attached in self.pads.values_mut() {
            attached.sent = None;
            attached.last_sent = None;
        }
    }

    /// The snapshots due at `now`, and marks them sent.
    ///
    /// A changed state is due once [`PAD_COALESCE`] has passed since the last
    /// snapshot; an unchanged one once [`PAD_KEEPALIVE`] has. A pad that was
    /// never sent is due at once.
    pub(crate) fn due(&mut self, now: Instant) -> Vec<GamepadState> {
        let mut due = Vec::new();
        for attached in self.pads.values_mut() {
            let changed = attached.sent != Some(attached.state);
            let ready = match attached.last_sent {
                None => true,
                Some(last) => {
                    let elapsed = now.saturating_duration_since(last);
                    if changed {
                        elapsed >= PAD_COALESCE
                    } else {
                        elapsed >= PAD_KEEPALIVE
                    }
                }
            };
            if ready {
                attached.sent = Some(attached.state);
                attached.last_sent = Some(now);
                due.push(attached.state);
            }
        }
        due
    }

    /// The newest state of one pad, if it is attached.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn state(&self, pad: u8) -> Option<GamepadState> {
        self.pads.get(&pad).map(|attached| attached.state)
    }

    /// How many pads are attached.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.pads.len()
    }

    /// Whether no pad is attached.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.pads.is_empty()
    }
}

/// One motor pair the host asked for, and when it stops being valid.
#[derive(Debug, Clone, Copy)]
struct Motor {
    low: u16,
    high: u16,
    expires: Instant,
}

/// The rumble the host asked for, with the ttl that ends it.
///
/// The host repeats a non-zero command every 100 ms with a fresh
/// [`oyna_protocol::gamepad::RUMBLE_TTL_MS`], so a lost datagram costs one
/// repeat. A command that never arrives again stops the motors when its ttl
/// passes, which is what keeps a pad from buzzing after a dropout.
#[derive(Debug, Default)]
pub(crate) struct RumbleIn {
    motors: BTreeMap<u8, Motor>,
}

impl RumbleIn {
    /// A state with every motor stopped.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Applies one command.
    ///
    /// Returns the motors to drive when the level changed, and `None` for a
    /// repeat of the level already running (the ttl is still extended) and for
    /// a stop of a pad that was not buzzing.
    pub(crate) fn apply(&mut self, command: Rumble, now: Instant) -> Option<(u8, u16, u16)> {
        // A zero ttl is not a duration; treat it as a stop rather than as a
        // command that expires before it is applied.
        if command.is_stop() || command.ttl_ms == 0 {
            return self.stop(command.pad);
        }
        let expires = now + Duration::from_millis(u64::from(command.ttl_ms));
        if let Some(motor) = self.motors.get_mut(&command.pad) {
            let changed = motor.low != command.low || motor.high != command.high;
            motor.low = command.low;
            motor.high = command.high;
            motor.expires = expires;
            return changed.then_some((command.pad, command.low, command.high));
        }
        self.motors.insert(
            command.pad,
            Motor {
                low: command.low,
                high: command.high,
                expires,
            },
        );
        Some((command.pad, command.low, command.high))
    }

    /// Stops one pad's motors. Returns the stop to drive, if it was buzzing.
    pub(crate) fn stop(&mut self, pad: u8) -> Option<(u8, u16, u16)> {
        self.motors.remove(&pad).map(|_| (pad, 0, 0))
    }

    /// Stops every motor whose ttl has passed.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<(u8, u16, u16)> {
        let expired: Vec<u8> = self
            .motors
            .iter()
            .filter(|(_, motor)| now >= motor.expires)
            .map(|(&pad, _)| pad)
            .collect();
        expired
            .into_iter()
            .filter_map(|pad| self.stop(pad))
            .collect()
    }

    /// Whether any motor is running.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        !self.motors.is_empty()
    }

    /// The level one pad's motors are at, if they are running.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn level(&self, pad: u8) -> Option<(u16, u16)> {
        self.motors.get(&pad).map(|motor| (motor.low, motor.high))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::gamepad::{PAD_A, PAD_B, RUMBLE_TTL_MS};

    fn pressed(pad: u8, buttons: u32) -> GamepadState {
        GamepadState {
            buttons,
            ..GamepadState::neutral(pad)
        }
    }

    #[test]
    fn a_new_pad_is_due_at_once_and_then_only_on_a_change() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        assert!(pads.attach(0, PadKind::Xbox, "Xbox Wireless Controller"));
        assert_eq!(pads.due(now), vec![GamepadState::neutral(0)]);
        // Nothing changed and the keep-alive has not come round yet.
        assert_eq!(pads.due(now + Duration::from_millis(10)), Vec::new());
        // A change goes out within the coalescing window.
        assert!(pads.update(pressed(0, PAD_A)));
        assert_eq!(pads.due(now + Duration::from_micros(500)), Vec::new());
        assert_eq!(
            pads.due(now + PAD_COALESCE),
            vec![pressed(0, PAD_A)],
            "a change is sent once the millisecond has passed"
        );
    }

    #[test]
    fn an_unchanged_state_is_repeated_every_fifty_milliseconds() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "pad");
        pads.due(now);
        assert_eq!(pads.due(now + Duration::from_millis(49)), Vec::new());
        assert_eq!(
            pads.due(now + PAD_KEEPALIVE),
            vec![GamepadState::neutral(0)],
            "the keep-alive repairs a lost release"
        );
    }

    #[test]
    fn a_thousand_hertz_controller_costs_one_snapshot_per_millisecond() {
        let mut pads = PadScheduler::new();
        let start = Instant::now();
        pads.attach(0, PadKind::Xbox, "pad");
        pads.due(start);
        let mut sent = 0;
        for step in 1..=1000u32 {
            let now = start + Duration::from_micros(u64::from(step) * 100);
            pads.update(pressed(0, if step % 2 == 0 { PAD_A } else { PAD_B }));
            sent += pads.due(now).len();
        }
        // 100 ms of 1 kHz reports, at most one snapshot per millisecond.
        assert!(sent <= 100, "sent {sent} snapshots in 100 ms");
        assert!(sent >= 90, "sent only {sent} snapshots in 100 ms");
    }

    #[test]
    fn two_pads_are_scheduled_independently() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "first");
        pads.attach(1, PadKind::PlayStation, "second");
        let first = pads.due(now);
        assert_eq!(first.len(), 2);
        assert!(pads.update(pressed(1, PAD_B)));
        let due = pads.due(now + PAD_COALESCE);
        assert_eq!(due, vec![pressed(1, PAD_B)], "only the pad that changed");
    }

    #[test]
    fn a_pad_index_at_or_above_the_cap_is_refused_and_a_repeat_keeps_the_pad() {
        let mut pads = PadScheduler::new();
        assert!(!pads.attach(MAX_VIEWER_PADS, PadKind::Xbox, "too many"));
        assert!(pads.attach(0, PadKind::Xbox, "pad"));
        assert!(!pads.attach(0, PadKind::Xbox, "again"));
        assert_eq!(pads.len(), 1);
        assert!(pads.detach(0));
        assert!(!pads.detach(0));
        assert!(pads.is_empty());
    }

    #[test]
    fn a_snapshot_for_an_unattached_pad_is_refused() {
        let mut pads = PadScheduler::new();
        assert!(!pads.update(pressed(3, PAD_A)));
        assert!(pads.state(3).is_none());
    }

    #[test]
    fn a_resume_re_attaches_every_pad_and_forces_a_snapshot() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "first");
        pads.attach(2, PadKind::Switch, "second");
        pads.due(now);
        assert_eq!(pads.due(now + Duration::from_millis(10)), Vec::new());
        assert_eq!(
            pads.attached(),
            vec![
                (0, PadKind::Xbox, String::from("first")),
                (2, PadKind::Switch, String::from("second")),
            ]
        );
        pads.reset_sent();
        assert_eq!(
            pads.due(now + Duration::from_millis(10)).len(),
            2,
            "a new link sends every pad at once"
        );
    }

    #[test]
    fn rumble_runs_until_its_ttl_passes() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        let command = Rumble {
            pad: 0,
            low: 40_000,
            high: 10_000,
            ttl_ms: RUMBLE_TTL_MS,
        };
        assert_eq!(rumble.apply(command, now), Some((0, 40_000, 10_000)));
        assert!(rumble.is_active());
        // A repeat of the same level extends the ttl without re-driving it.
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(100)),
            None
        );
        assert!(
            rumble.expire(now + Duration::from_millis(300)).is_empty(),
            "the repeat pushed the deadline out"
        );
        assert_eq!(
            rumble.expire(now + Duration::from_millis(350)),
            vec![(0, 0, 0)],
            "a lost stop ends within the ttl"
        );
        assert!(!rumble.is_active());
    }

    #[test]
    fn a_changed_level_is_driven_again_and_a_stop_is_sent_once() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        let mut command = Rumble {
            pad: 1,
            low: 1_000,
            high: 0,
            ttl_ms: RUMBLE_TTL_MS,
        };
        assert_eq!(rumble.apply(command, now), Some((1, 1_000, 0)));
        command.low = 60_000;
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(100)),
            Some((1, 60_000, 0))
        );
        command.low = 0;
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(200)),
            Some((1, 0, 0))
        );
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(300)),
            None,
            "a second stop has nothing to stop"
        );
        assert_eq!(rumble.level(1), None);
    }

    #[test]
    fn a_zero_ttl_is_a_stop_and_pads_do_not_share_motors() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        rumble.apply(
            Rumble {
                pad: 0,
                low: 5,
                high: 5,
                ttl_ms: RUMBLE_TTL_MS,
            },
            now,
        );
        rumble.apply(
            Rumble {
                pad: 1,
                low: 7,
                high: 7,
                ttl_ms: RUMBLE_TTL_MS,
            },
            now,
        );
        assert_eq!(rumble.level(0), Some((5, 5)));
        assert_eq!(rumble.level(1), Some((7, 7)));
        assert_eq!(
            rumble.apply(
                Rumble {
                    pad: 0,
                    low: 9,
                    high: 9,
                    ttl_ms: 0,
                },
                now
            ),
            Some((0, 0, 0))
        );
        assert_eq!(rumble.level(1), Some((7, 7)), "the other pad keeps going");
    }
}
