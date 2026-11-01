//! `IOPMAssertion` idle-sleep assertions for the Mac host (plan 17, WK1).
//!
//! The engine decides *when* the machine must stay awake ([`SessionPower`]);
//! this module is the platform half, one assertion id per kind of sleep. IOKit
//! calls live in [`crate::sys`], the only module allowed `unsafe`.
//!
//! [`SessionPower`]: oyna_host_engine::SessionPower

use std::sync::{Mutex, PoisonError};

use oyna_host_engine::PowerAssertion;

/// The IOKit assertion ids currently held; zero means "not held".
#[derive(Debug, Default)]
struct Held {
    system: u32,
    display: u32,
}

/// Holds `kIOPMAssertPreventUserIdleSystemSleep` and
/// `kIOPMAssertPreventUserIdleDisplaySleep` while a session is served.
#[derive(Debug, Default)]
pub struct MacPower {
    held: Mutex<Held>,
}

impl MacPower {
    /// A backend that holds nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn take(&self, display_assertion: bool) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = if display_assertion {
            &mut held.display
        } else {
            &mut held.system
        };
        if *slot != 0 {
            return;
        }
        match crate::sys::create_power_assertion(display_assertion) {
            Ok(id) => *slot = id,
            Err(error) => {
                // A Mac that refuses the assertion still serves the session;
                // it may just go to sleep if nobody touches it.
                tracing::warn!(
                    %error,
                    assertion = if display_assertion { "display" } else { "system" },
                    "could not take the power assertion"
                );
            }
        }
    }

    fn release(&self, display_assertion: bool) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = if display_assertion {
            &mut held.display
        } else {
            &mut held.system
        };
        let id = std::mem::replace(slot, 0);
        if id == 0 {
            return;
        }
        if let Err(error) = crate::sys::release_power_assertion(id) {
            tracing::warn!(
                %error,
                assertion = if display_assertion { "display" } else { "system" },
                "could not release the power assertion"
            );
        }
    }
}

impl PowerAssertion for MacPower {
    fn take_system(&self) {
        self.take(false);
    }

    fn release_system(&self) {
        self.release(false);
    }

    fn take_display(&self) {
        self.take(true);
    }

    fn release_display(&self) {
        self.release(true);
    }
}
