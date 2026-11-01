//! Keeping the host machine awake while a viewer is being served.
//!
//! Plan 17 WK1. The engine owns the session count; the platform owns the
//! assertion. [`SessionPower`] is the engine's half: it creates the platform
//! assertion when the first session starts and releases it when the last one
//! ends, including when a session exits through an error. Host shutdown calls
//! [`SessionPower::release_all`] so a machine is never left with an assertion
//! that no session owns.
//!
//! The platform trait is deliberately two calls per kind of sleep so a test
//! can count them: `take_system`/`release_system` and
//! `take_display`/`release_display`. On macOS those are
//! `IOPMAssertionCreateWithName`/`IOPMAssertionRelease` in
//! `crates/host-macos/src/power.rs`; the Windows host passes no power backend
//! and keeps its current behaviour.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

/// Which idle sleep a host is preventing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerScope {
    /// `kIOPMAssertPreventUserIdleSystemSleep`: the machine does not sleep, so
    /// the session survives.
    System,
    /// `kIOPMAssertPreventUserIdleDisplaySleep`: the panel also stays on while
    /// a session is active.
    Display,
}

/// The platform's power assertions.
///
/// Calls are idempotent: taking an assertion that is already held is a no-op,
/// and releasing one that is not held is a no-op. [`SessionPower`] already
/// reference-counts sessions, so the platform implementation only has to track
/// its own assertion ids.
pub trait PowerAssertion: Send + Sync + fmt::Debug {
    /// Takes the system-sleep assertion, if it is not held.
    fn take_system(&self);

    /// Releases the system-sleep assertion, if it is held.
    fn release_system(&self);

    /// Takes the display-sleep assertion, if it is not held.
    fn take_display(&self);

    /// Releases the display-sleep assertion, if it is held.
    fn release_display(&self);
}

#[derive(Debug, Default)]
struct Held {
    sessions: usize,
}

/// The engine's session-held power assertions.
///
/// One value per host process. Every served session holds a [`PowerHold`];
/// the first hold creates both assertions and the last drop releases them.
#[derive(Debug)]
pub struct SessionPower {
    assertions: Arc<dyn PowerAssertion>,
    held: Mutex<Held>,
}

impl SessionPower {
    /// Wraps a platform backend.
    #[must_use]
    pub fn new(assertions: Arc<dyn PowerAssertion>) -> Arc<Self> {
        Arc::new(Self {
            assertions,
            held: Mutex::new(Held::default()),
        })
    }

    /// Takes a hold for one session; the assertion appears on the first hold.
    pub fn hold(self: &Arc<Self>) -> PowerHold {
        let first = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            held.sessions += 1;
            held.sessions == 1
        };
        if first {
            tracing::info!("keeping this Mac awake while a session is served");
            self.assertions.take_system();
            self.assertions.take_display();
        }
        PowerHold {
            power: Arc::clone(self),
        }
    }

    /// Releases one session's hold; the last one releases the assertions.
    fn release_one(&self) {
        let last = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            if held.sessions == 0 {
                // A hold dropped after `release_all` (host shutdown): the
                // assertions are already gone and must not be released twice.
                return;
            }
            held.sessions -= 1;
            held.sessions == 0
        };
        if last {
            self.assertions.release_system();
            self.assertions.release_display();
            tracing::info!("the last session ended; this Mac may sleep again");
        }
    }

    /// Releases every assertion now, whatever the session count says.
    ///
    /// Used on host shutdown: spawned session tasks may still be unwinding, and
    /// the machine must not be kept awake by a host that is no longer serving.
    pub fn release_all(&self) {
        let had_sessions = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            let had = held.sessions > 0;
            held.sessions = 0;
            had
        };
        if had_sessions {
            self.assertions.release_system();
            self.assertions.release_display();
            tracing::info!("host shutdown released the power assertions");
        }
    }
}

/// One session's hold. Dropping it releases the session's share.
#[derive(Debug)]
pub struct PowerHold {
    power: Arc<SessionPower>,
}

impl Drop for PowerHold {
    fn drop(&mut self) {
        self.power.release_one();
    }
}

/// A [`PowerAssertion`] that only counts calls, for hosts and tests with no
/// power management.
#[derive(Debug, Default)]
pub struct CountingPower {
    takes: Mutex<Vec<PowerScope>>,
    releases: Mutex<Vec<PowerScope>>,
}

impl CountingPower {
    /// A fresh counter.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// How many times `scope` was taken.
    #[must_use]
    pub fn takes(&self, scope: PowerScope) -> usize {
        self.takes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|taken| **taken == scope)
            .count()
    }

    /// How many times `scope` was released.
    #[must_use]
    pub fn releases(&self, scope: PowerScope) -> usize {
        self.releases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|released| **released == scope)
            .count()
    }

    fn note(list: &Mutex<Vec<PowerScope>>, scope: PowerScope) {
        list.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(scope);
    }
}

impl PowerAssertion for CountingPower {
    fn take_system(&self) {
        Self::note(&self.takes, PowerScope::System);
    }

    fn release_system(&self) {
        Self::note(&self.releases, PowerScope::System);
    }

    fn take_display(&self) {
        Self::note(&self.takes, PowerScope::Display);
    }

    fn release_display(&self) {
        Self::note(&self.releases, PowerScope::Display);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_session_takes_and_releases_both_assertions() {
        let backend = CountingPower::new();
        let power = SessionPower::new(backend.clone());
        let hold = power.hold();
        assert_eq!(backend.takes(PowerScope::System), 1);
        assert_eq!(backend.takes(PowerScope::Display), 1);
        assert_eq!(backend.releases(PowerScope::System), 0);
        drop(hold);
        assert_eq!(backend.releases(PowerScope::System), 1);
        assert_eq!(backend.releases(PowerScope::Display), 1);
    }

    #[test]
    fn concurrent_sessions_share_one_assertion_pair() {
        let backend = CountingPower::new();
        let power = SessionPower::new(backend.clone());
        let first = power.hold();
        let second = power.hold();
        assert_eq!(backend.takes(PowerScope::System), 1, "one take for two");
        drop(first);
        assert_eq!(backend.releases(PowerScope::System), 0, "one still open");
        drop(second);
        assert_eq!(backend.releases(PowerScope::System), 1);
    }

    #[test]
    fn shutdown_releases_once_and_late_drops_are_harmless() {
        let backend = CountingPower::new();
        let power = SessionPower::new(backend.clone());
        let first = power.hold();
        let second = power.hold();
        power.release_all();
        assert_eq!(backend.releases(PowerScope::System), 1);
        assert_eq!(backend.releases(PowerScope::Display), 1);
        drop((first, second));
        assert_eq!(
            backend.releases(PowerScope::System),
            1,
            "a task unwinding after shutdown does not release twice"
        );
        power.release_all();
        assert_eq!(backend.releases(PowerScope::System), 1, "nothing held");
    }
}
