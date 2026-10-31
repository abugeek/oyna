//! Offer lifetime and rejection limits for the device that is waiting to be
//! paired. Time is passed in, so the logic is testable without sleeping.

use std::time::{Duration, Instant};

/// How long a pairing offer stays open.
pub const OFFER_LIFETIME: Duration = Duration::from_secs(120);
/// Rejections allowed before the lockout starts.
pub const MAX_REJECTIONS: u32 = 5;
/// How long new attempts are refused after [`MAX_REJECTIONS`] rejections.
pub const LOCKOUT: Duration = Duration::from_secs(30);

/// Why an attempt may not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error("the pairing offer has expired")]
    Expired,
    #[error("the pairing offer was already used")]
    Used,
    #[error("too many rejected attempts; try again in {remaining:?}")]
    LockedOut { remaining: Duration },
}

/// Guards one pairing offer.
#[derive(Debug, Clone)]
pub struct OfferGate {
    expires_at: Instant,
    rejections: u32,
    locked_until: Option<Instant>,
    used: bool,
}

impl OfferGate {
    /// Opens an offer at `now`; it expires after [`OFFER_LIFETIME`].
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            expires_at: now + OFFER_LIFETIME,
            rejections: 0,
            locked_until: None,
            used: false,
        }
    }

    /// Whether an attempt may start at `now`.
    pub fn check(&self, now: Instant) -> Result<(), GateError> {
        if self.used {
            return Err(GateError::Used);
        }
        if now >= self.expires_at {
            return Err(GateError::Expired);
        }
        match self.locked_until {
            Some(until) if now < until => Err(GateError::LockedOut {
                remaining: until - now,
            }),
            _ => Ok(()),
        }
    }

    /// Records a rejected attempt: the person said no, the typed code was
    /// wrong, or the exchange failed a check. The fifth starts the lockout.
    pub fn record_rejection(&mut self, now: Instant) {
        if self.locked_until.is_some_and(|until| now >= until) {
            self.locked_until = None;
            self.rejections = 0;
        }
        self.rejections += 1;
        tracing::warn!(rejections = self.rejections, "pairing attempt rejected");
        if self.rejections >= MAX_REJECTIONS {
            self.locked_until = Some(now + LOCKOUT);
            self.rejections = 0;
            tracing::warn!(lockout = ?LOCKOUT, "too many rejected pairing attempts");
        }
    }

    /// Marks the offer as used after a successful pairing.
    pub fn consume(&mut self) {
        self.used = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offer_expires_after_two_minutes() {
        let start = Instant::now();
        let gate = OfferGate::new(start);
        assert!(gate.check(start + Duration::from_secs(119)).is_ok());
        assert_eq!(
            gate.check(start + Duration::from_secs(120)),
            Err(GateError::Expired)
        );
    }

    #[test]
    fn fifth_rejection_locks_out_for_thirty_seconds() {
        let start = Instant::now();
        let mut gate = OfferGate::new(start);
        for _ in 0..4 {
            gate.record_rejection(start);
            assert!(gate.check(start).is_ok());
        }
        gate.record_rejection(start);
        assert!(matches!(
            gate.check(start + Duration::from_secs(29)),
            Err(GateError::LockedOut { .. })
        ));
        assert!(gate.check(start + Duration::from_secs(30)).is_ok());
    }

    #[test]
    fn counter_restarts_after_a_lockout() {
        let start = Instant::now();
        let mut gate = OfferGate::new(start);
        for _ in 0..5 {
            gate.record_rejection(start);
        }
        let later = start + Duration::from_secs(31);
        for _ in 0..4 {
            gate.record_rejection(later);
        }
        assert!(gate.check(later).is_ok());
        gate.record_rejection(later);
        assert!(gate.check(later).is_err());
    }

    #[test]
    fn used_offer_is_refused() {
        let start = Instant::now();
        let mut gate = OfferGate::new(start);
        gate.consume();
        assert_eq!(gate.check(start), Err(GateError::Used));
    }
}
