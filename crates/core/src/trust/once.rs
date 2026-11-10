//! One-time trust: a device paired with "Just this once".
//!
//! Both people compared the code, so the peer's key is as well proven as after a
//! normal pairing, but nothing is written to the trust file and nobody is asked
//! to unlock. The device is trusted in memory only:
//!
//! - for [`ONCE_START_WINDOW`] after the pairing, to open its session;
//! - while a session with it is open (the host marks that with
//!   [`TrustStore::begin_once`](super::TrustStore::begin_once));
//! - for [`ONCE_RECONNECT_GRACE`] after that session ends, so a network blip
//!   does not need a new code;
//! - and never past [`ONCE_LIFETIME`] from the pairing, or after a restart.
//!
//! A one-time device is never part of the person's group: it is not listed with
//! the trusted devices, receives no introductions, cannot sign records or
//! approvals, and keeps no wake details or advertising key.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::TrustedDevice;
use crate::identity::PUBLIC_KEY_LEN;

/// How long a one-time device has to open its session after the pairing.
pub const ONCE_START_WINDOW: Duration = Duration::from_secs(120);
/// How long a one-time device may reconnect after its session drops.
pub const ONCE_RECONNECT_GRACE: Duration = Duration::from_secs(30);
/// The longest a one-time pairing lasts, counted from the pairing.
pub const ONCE_LIFETIME: Duration = Duration::from_secs(3_600);

type Key = [u8; PUBLIC_KEY_LEN];

#[derive(Debug)]
struct Grant {
    device: TrustedDevice,
    /// Trusted until then when no session is open.
    valid_until: Instant,
    /// Never trusted after this.
    deadline: Instant,
    /// Open sessions with this device.
    active: u32,
}

impl Grant {
    fn valid(&self, now: Instant) -> bool {
        now < self.deadline && (self.active > 0 || now < self.valid_until)
    }
}

#[derive(Debug, Default)]
pub(super) struct OnceList(BTreeMap<Key, Grant>);

impl OnceList {
    /// Trusts `device` for `window` from `now`, capped at [`ONCE_LIFETIME`].
    /// A second one-time pairing with the same key starts over.
    pub(super) fn insert(&mut self, device: TrustedDevice, now: Instant, window: Duration) {
        let deadline = now + ONCE_LIFETIME;
        let valid_until = (now + window).min(deadline);
        self.0.insert(
            device.public_key,
            Grant {
                device,
                valid_until,
                deadline,
                active: 0,
            },
        );
    }

    pub(super) fn get(&self, key: &Key, now: Instant) -> Option<&TrustedDevice> {
        self.0
            .get(key)
            .filter(|grant| grant.valid(now))
            .map(|grant| &grant.device)
    }

    /// Marks a session open. Returns how long it may run, or `None` when the
    /// device is no longer trusted.
    pub(super) fn begin(&mut self, key: &Key, now: Instant) -> Option<Duration> {
        let grant = self.0.get_mut(key).filter(|grant| grant.valid(now))?;
        grant.active += 1;
        Some(grant.deadline.saturating_duration_since(now))
    }

    /// Marks a session closed; the last one starts the reconnect grace.
    pub(super) fn end(&mut self, key: &Key, now: Instant) {
        if let Some(grant) = self.0.get_mut(key) {
            grant.active = grant.active.saturating_sub(1);
            if grant.active == 0 {
                grant.valid_until = (now + ONCE_RECONNECT_GRACE).min(grant.deadline);
            }
        }
        self.prune(now);
    }

    pub(super) fn remove(&mut self, key: &Key) -> bool {
        self.0.remove(key).is_some()
    }

    pub(super) fn prune(&mut self, now: Instant) {
        self.0.retain(|_, grant| grant.valid(now));
    }

    pub(super) fn devices(&self, now: Instant) -> Vec<TrustedDevice> {
        self.0
            .values()
            .filter(|grant| grant.valid(now))
            .map(|grant| grant.device.clone())
            .collect()
    }
}
