//! One unused compression session per display source. A new connection
//! never waits for preparation, an outstanding callback or teardown.
//! Neither the last screen image nor the old sink enters this slot.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};

use super::{DISPLAY_LOOKUP_TTL, SessionConfig};
use crate::encoder::PreparedEncoder;
use crate::sys;

// A phone returning through a fresh process can take five seconds between
// opens. Only the unused, primed compression session needs that extra time.
const DISPLAY_TTL: Duration = Duration::from_secs(3);
const ENCODER_TTL: Duration = Duration::from_secs(6);

#[derive(Default)]
pub(super) struct Standby(Mutex<Option<Offer>>);

impl std::fmt::Debug for Standby {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Standby").finish_non_exhaustive()
    }
}

struct Offer {
    started: Instant,
    session: SessionConfig,
    encoder: Option<PreparedEncoder>,
    display: Option<((u32, u32), sys::ContentRequest)>,
}

impl Offer {
    fn matches(&self, requested: SessionConfig, elapsed: Duration) -> bool {
        requested == self.session && elapsed < ENCODER_TTL
    }
}

impl Standby {
    /// Leave the encoder in place until the negotiated format is known.
    /// The lookup can have at most one consumer and must have enough
    /// lifetime left for the entire greeting window.
    pub(super) fn take_display(
        &self,
        id: u32,
        pixels: (u32, u32),
        menu_bar: bool,
    ) -> Option<sys::ContentRequest> {
        let (size, request) = {
            let mut slot = self.0.try_lock().ok()?;
            let offer = slot.as_mut()?;
            if offer.session.display_id != id
                || offer.started.elapsed() >= DISPLAY_TTL.saturating_sub(DISPLAY_LOOKUP_TTL)
            {
                return None;
            }
            offer.display.take()?
        };
        if size != pixels {
            return None;
        }
        request.try_ready(id, menu_bar)
    }

    pub(super) fn take(&self, session: SessionConfig) -> Option<PreparedEncoder> {
        let mut slot = self.0.try_lock().ok()?;
        let offer = slot.as_ref()?;
        if !offer.matches(session, offer.started.elapsed()) || !offer.encoder.as_ref()?.ready() {
            return None;
        }
        slot.take()?.encoder
    }

    pub(super) fn replenish(self: &Arc<Self>, session: SessionConfig) {
        // Bound speculative surface memory and leave low-latency VBR alone.
        if !session.constant_quality() || session.width > 1920 || session.height > 1080 {
            return;
        }
        let started = Instant::now();
        {
            let Ok(mut slot) = self.0.try_lock() else {
                return;
            };
            if slot.is_some() {
                return;
            }
            *slot = Some(Offer {
                started,
                session,
                encoder: None,
                display: None,
            });
        }
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInitiated,
        ));
        // Timers hold weak references. An old expiry must never remove
        // another session's replacement, even after a quick reconnect.
        let weak = Arc::downgrade(self);
        let expire = weak.clone();
        let when = DispatchTime::try_from(ENCODER_TTL).unwrap_or(DispatchTime::NOW);
        if queue
            .after(when, move || {
                if let Some(standby) = expire.upgrade() {
                    standby.expire(started);
                }
            })
            .is_err()
        {
            self.expire(started);
            return;
        }
        let metadata = weak.clone();
        let when = DispatchTime::try_from(DISPLAY_TTL).unwrap_or(DispatchTime::NOW);
        if queue
            .after(when, move || {
                if let Some(standby) = metadata.upgrade() {
                    standby.expire_display(started);
                }
            })
            .is_err()
        {
            self.expire(started);
            return;
        }
        queue.exec_async(move || {
            if weak.strong_count() == 0 || started.elapsed() >= DISPLAY_TTL {
                return;
            }
            // Only prefetch metadata for the same authorized main display.
            // Do not retain a stream, a filter or a frame across connections.
            let display = sys::main_display_pixels()
                .filter(|_| sys::main_display_id() == Some(session.display_id))
                .map(|size| (size, sys::request_content()));
            // Publish the independent lookup before a potentially slow
            // hardware call. Expiry cannot be undone by a late preparation.
            if let Some(standby) = weak.upgrade()
                && let Ok(mut slot) = standby.0.lock()
                && let Some(offer) = slot.as_mut()
                && offer.started == started
                && started.elapsed() < DISPLAY_TTL
            {
                offer.display = display;
            } else {
                return;
            }
            let encoder = PreparedEncoder::prepare(
                session.codec,
                session.width,
                session.height,
                session.fps,
                session.bitrate_bps,
                session.quality_factor,
            );
            if let Some(standby) = weak.upgrade()
                && let Ok(mut slot) = standby.0.lock()
                && let Some(offer) = slot.as_mut()
                && offer.started == started
            {
                if encoder.is_some() {
                    offer.encoder = encoder;
                } else {
                    *slot = None;
                }
            }
        });
    }

    fn expire_display(&self, started: Instant) {
        let display = self.0.lock().ok().and_then(|mut slot| {
            let offer = slot.as_mut().filter(|offer| offer.started == started)?;
            offer.display.take()
        });
        drop(display);
    }

    fn expire(&self, started: Instant) {
        // Invalidating an encoder can wait for a callback. Release the
        // slot lock first, even when the private sample has stalled.
        let expired = self
            .0
            .lock()
            .ok()
            .and_then(|mut slot| slot.take_if(|offer| offer.started == started));
        drop(expired);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annexb::WireCodec;

    fn settings() -> SessionConfig {
        SessionConfig {
            display_id: 1,
            codec: WireCodec::H264,
            width: 1114,
            height: 720,
            fps: 30,
            bitrate_bps: 8_000_000,
            quality: true,
            quality_factor: 0.72,
            show_cursor: true,
        }
    }

    #[test]
    fn a_changed_or_expired_offer_cannot_match() {
        let session = settings();
        let ready = Offer {
            started: Instant::now(),
            session,
            encoder: None,
            display: None,
        };
        assert!(ready.matches(session, Duration::ZERO));
        assert!(!ready.matches(session, ENCODER_TTL));
        for changed in [
            SessionConfig {
                display_id: 2,
                ..session
            },
            SessionConfig {
                width: 1280,
                ..session
            },
            SessionConfig {
                height: 1080,
                ..session
            },
            SessionConfig {
                codec: WireCodec::Hevc,
                ..session
            },
            SessionConfig {
                bitrate_bps: 7_200_000,
                ..session
            },
            SessionConfig { fps: 60, ..session },
            SessionConfig {
                quality: false,
                ..session
            },
            SessionConfig {
                quality_factor: 0.75,
                ..session
            },
            SessionConfig {
                show_cursor: false,
                ..session
            },
        ] {
            assert!(!ready.matches(changed, Duration::ZERO));
        }
    }

    #[test]
    fn a_cold_reopen_can_use_the_encoder_after_metadata_expires() {
        let standby = Standby::default();
        let session = settings();
        let started = Instant::now();
        *standby.0.lock().unwrap() = Some(Offer {
            started,
            session,
            encoder: None,
            display: Some(((1920, 1080), sys::ContentRequest::disconnected())),
        });
        standby.expire_display(started.checked_sub(Duration::from_millis(1)).unwrap());
        assert!(
            standby
                .0
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .display
                .is_some()
        );
        standby.expire_display(started);
        let slot = standby.0.lock().unwrap();
        let offer = slot.as_ref().unwrap();
        assert!(offer.display.is_none());
        assert!(offer.matches(session, Duration::from_secs(5)));
        assert!(!offer.matches(session, ENCODER_TTL));
    }

    #[test]
    fn invalid_or_unfinished_display_offers_leave_the_encoder_slot_intact() {
        let standby = Standby::default();
        let session = settings();
        let pixels = (1920, 1080);
        let install = |age| {
            *standby.0.lock().unwrap() = Some(Offer {
                started: Instant::now().checked_sub(age).unwrap(),
                session,
                encoder: None,
                display: Some((pixels, sys::ContentRequest::disconnected())),
            });
        };
        let has_display = || {
            standby
                .0
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .display
                .is_some()
        };
        install(DISPLAY_TTL.saturating_sub(DISPLAY_LOOKUP_TTL));
        assert!(standby.take_display(1, pixels, false).is_none());
        assert!(has_display());
        install(Duration::ZERO);
        assert!(standby.take_display(2, pixels, false).is_none());
        assert!(has_display());
        assert!(standby.take_display(1, (800, 600), false).is_none());
        assert!(!has_display());
        install(Duration::ZERO);
        assert!(standby.take_display(1, pixels, false).is_none());
        assert!(!has_display());
    }

    #[test]
    fn a_preparing_or_locked_slot_does_not_block_and_stale_expiry_is_harmless() {
        let standby = Standby::default();
        let started = Instant::now();
        let session = settings();
        {
            let mut slot = standby.0.lock().unwrap();
            *slot = Some(Offer {
                started,
                session,
                encoder: None,
                display: None,
            });
            assert!(standby.take(session).is_none());
        }
        assert!(standby.take(session).is_none());
        standby.expire(started.checked_sub(Duration::from_millis(1)).unwrap());
        assert!(standby.0.lock().unwrap().is_some());
        standby.expire(started);
        assert!(standby.0.lock().unwrap().is_none());
    }
}
