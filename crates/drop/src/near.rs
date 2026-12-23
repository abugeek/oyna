//! Which device is nearest, from how strongly each one's Bluetooth is heard
//! (task 29, section 3.6).
//!
//! It only suggests a device; the person sends. So when it isn't clear it says
//! nothing: a wrong name is worse than none.
//!
//! The limits are a first tuning, not a proof. They were chosen by replaying six
//! recordings from the touch test (iPhone 15 Pro Max, Honor X8 and MacBook,
//! 2026-12-23) and scored on the same six: the right device 57% of the time, a
//! wrong one 0.6%, otherwise nobody, and up to 18 s before the first name.
//! Tuned on one session and scored on another, wrong names rose to 3%. Which
//! device was nearest was inferred afterwards, not written down. `FLOOR` is a
//! guess: nothing was recorded from across a room.

use std::collections::{HashMap, VecDeque};

/// How long a reading counts, in seconds.
const MEMORY: f64 = 4.0;
/// Readings needed before a device can be picked. A Mac may hear an Android phone
/// only every second and a half.
const ENOUGH: usize = 3;
/// Readings kept for one device, and devices kept. A phone hears some thirty a
/// second.
const MOST_READINGS: usize = 256;
const MOST_DEVICES: usize = 64;
/// Weaker than this is across the room, in dBm.
const FLOOR: i16 = -65;
/// How much stronger than the next one it has to be, in dB.
const LEAD: i16 = 8;
/// For how long, in seconds.
const SETTLED: f64 = 1.0;

/// Listens for a while and names the nearest device. Times are seconds on any
/// clock that only goes forward.
#[derive(Debug, Default)]
pub struct Nearness {
    heard: HashMap<[u8; 32], VecDeque<(f64, i16)>>,
    /// The one in front, and since when.
    leader: Option<([u8; 32], f64)>,
}

impl Nearness {
    /// One reading. Systems say 127 or 0 when they don't know.
    pub fn heard(&mut self, device: [u8; 32], dbm: i16, now: f64) {
        if !(-120..0).contains(&dbm) || !now.is_finite() {
            return;
        }
        if self.heard.len() >= MOST_DEVICES && !self.heard.contains_key(&device) {
            return;
        }
        let readings = self.heard.entry(device).or_default();
        if readings.len() == MOST_READINGS {
            readings.pop_front();
        }
        readings.push_back((now, dbm));
    }

    /// The nearest of the devices that are `ready`, once it is clear.
    pub fn nearest(&mut self, ready: &[[u8; 32]], now: f64) -> Option<[u8; 32]> {
        self.heard.retain(|_, readings| {
            readings.retain(|(at, _)| now - at <= MEMORY);
            !readings.is_empty()
        });
        let mut levels: Vec<(i16, usize, [u8; 32])> = self
            .heard
            .iter()
            .filter(|(device, _)| ready.contains(device))
            .map(|(device, readings)| (middle(readings), readings.len(), *device))
            .collect();
        levels.sort_unstable_by(|a, b| b.cmp(a));
        let clear = levels.first().filter(|(level, count, _)| {
            *count >= ENOUGH
                && *level >= FLOOR
                && levels.get(1).is_none_or(|next| level - next.0 >= LEAD)
        });
        let Some(&(_, _, device)) = clear else {
            self.leader = None;
            return None;
        };
        let since = match self.leader {
            Some((leader, since)) if leader == device => since,
            _ => now,
        };
        self.leader = Some((device, since));
        (now - since >= SETTLED).then_some(device)
    }

    /// How strongly a device is heard now, for measuring.
    #[must_use]
    pub fn level(&self, device: &[u8; 32]) -> Option<i16> {
        self.heard.get(device).map(middle)
    }
}

/// The median: one reading can be 20 dB off when a hand moves.
fn middle(readings: &VecDeque<(f64, i16)>) -> i16 {
    let mut levels: Vec<i16> = readings.iter().map(|(_, dbm)| *dbm).collect();
    levels.sort_unstable();
    levels.get(levels.len() / 2).copied().unwrap_or(i16::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: [u8; 32] = [1; 32];
    const MAC: [u8; 32] = [2; 32];
    const BOTH: [[u8; 32]; 2] = [PHONE, MAC];

    /// Ten readings a second from each, asking every time.
    fn listen(
        near: &mut Nearness,
        from: f64,
        secs: f64,
        levels: &[([u8; 32], i16)],
    ) -> Option<[u8; 32]> {
        let mut pick = None;
        let mut now = from;
        while now < from + secs {
            for (device, dbm) in levels {
                near.heard(*device, *dbm, now);
            }
            pick = near.nearest(&BOTH, now);
            now += 0.1;
        }
        pick
    }

    #[test]
    fn the_clearly_stronger_one_is_picked_after_a_moment() {
        let mut near = Nearness::default();
        assert_eq!(
            listen(&mut near, 0.0, 0.9, &[(PHONE, -45), (MAC, -60)]),
            None
        );
        assert_eq!(
            listen(&mut near, 0.9, 0.5, &[(PHONE, -45), (MAC, -60)]),
            Some(PHONE)
        );
        // Carried over to the other one.
        assert_eq!(
            listen(&mut near, 1.4, 4.0, &[(PHONE, -62), (MAC, -44)]),
            Some(MAC)
        );
        // Switched off: soon it is nobody.
        assert_eq!(near.nearest(&BOTH, 10.0), None);
        assert_eq!(near.level(&MAC), None);
    }

    #[test]
    fn it_says_nothing_when_it_is_not_clear() {
        let two_alike = [(PHONE, -50), (MAC, -55)];
        assert_eq!(listen(&mut Nearness::default(), 0.0, 3.0, &two_alike), None);
        assert_eq!(
            listen(&mut Nearness::default(), 0.0, 3.0, &[(PHONE, -82)]),
            None
        );
        // Readings the system couldn't take.
        for bad in [127, 0, -127] {
            assert_eq!(
                listen(&mut Nearness::default(), 0.0, 3.0, &[(PHONE, bad)]),
                None
            );
        }
    }

    #[test]
    fn one_wild_reading_changes_nothing() {
        let mut near = Nearness::default();
        listen(&mut near, 0.0, 2.0, &[(PHONE, -45), (MAC, -60)]);
        near.heard(MAC, -20, 2.0);
        near.heard(PHONE, -90, 2.0);
        assert_eq!(near.nearest(&BOTH, 2.0), Some(PHONE));
    }

    #[test]
    fn a_device_that_cannot_receive_is_not_in_the_way() {
        let mut near = Nearness::default();
        listen(&mut near, 0.0, 2.0, &[(PHONE, -50), (MAC, -45)]);
        for at in [2.0, 3.1] {
            let pick = near.nearest(&[PHONE], at);
            assert_eq!(pick, (at > 3.0).then_some(PHONE));
        }
    }

    #[test]
    fn a_noisy_room_takes_no_more_than_its_share() {
        let mut near = Nearness::default();
        for id in 0..=255u8 {
            for _ in 0..300 {
                near.heard([id; 32], -50, 0.0);
            }
        }
        assert_eq!(near.heard.len(), MOST_DEVICES);
        assert!(near.heard.values().all(|r| r.len() <= MOST_READINGS));
    }
}
