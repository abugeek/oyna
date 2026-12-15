//! Device-card thumbnails (`CONTROL_THUMBNAIL`).
//!
//! A viewer that wants a picture for a device card opens a pre-connected
//! session, asks for one still, decodes the keyframe it gets and closes. The
//! host answers through the same encoder and transport as a normal session, so
//! this module only decides whether a request is answered at all.

use std::time::{Duration, Instant};

/// The shortest gap between two answered requests on one session.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

/// Decides which thumbnail requests a session answers.
#[derive(Debug, Default, Clone)]
pub struct ThumbnailGate {
    last: Option<Instant>,
}

impl ThumbnailGate {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether to answer a request at `now`.
    ///
    /// `preconnected` is true while the session is still a paused pre-connect
    /// that was never activated; once it streams, the viewer already has
    /// pictures and the request is ignored. `allowed` is the permission
    /// table's verdict for [`crate::permissions::HostAction::Thumbnail`].
    pub fn admit(&mut self, now: Instant, preconnected: bool, allowed: bool) -> bool {
        if !preconnected || !allowed {
            return false;
        }
        if let Some(last) = self.last
            && now.saturating_duration_since(last) < MIN_INTERVAL
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn answers_only_a_permitted_preconnected_session() {
        let now = Instant::now();
        assert!(
            !ThumbnailGate::new().admit(now, false, true),
            "activated session"
        );
        assert!(
            !ThumbnailGate::new().admit(now, true, false),
            "not permitted"
        );
        assert!(ThumbnailGate::new().admit(now, true, true));
    }

    #[test]
    fn answers_at_most_one_request_per_interval() {
        let start = Instant::now();
        let mut gate = ThumbnailGate::new();
        assert!(gate.admit(start, true, true));
        assert!(!gate.admit(start + Duration::from_millis(1_999), true, true));
        assert!(gate.admit(start + MIN_INTERVAL, true, true));
    }

    #[test]
    fn a_refused_request_does_not_start_the_interval() {
        let start = Instant::now();
        let mut gate = ThumbnailGate::new();
        assert!(!gate.admit(start, true, false));
        assert!(gate.admit(start + Duration::from_millis(1), true, true));
    }
}
