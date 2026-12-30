//! Race one software IDR only when hardware has accepted the opening
//! picture but has not returned it. No additional capture or network path.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};
use oyna_host_engine::EncodedFrame;

use super::{EncoderCallback, VtEncoder, WireCodec, annexb, sys};

const GRACE: Duration = Duration::from_millis(32);
// Give the decoder a follow-up after the first picture has had time to
// latch. A burst of pictures in a single display interval cannot do this.
const REFRESH: Duration = Duration::from_millis(35);
const REFRESH_COUNT: u32 = 3;
pub(super) const PRIMARY_OFFSET: u64 = REFRESH_COUNT as u64 + 1;
const MAX_REFRESH_BYTES: usize = 48 * 1024;
const MAX_AGE_US: u64 = 750_000;
// All viewers share a single nonblocking permit. A wedged software session
// must never accumulate extra workers or starve the capture queue.
static BUSY: AtomicBool = AtomicBool::new(false);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

fn schedule(delay: Duration, work: impl FnOnce() + Send + 'static) {
    let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        DispatchQoS::UserInitiated,
    ));
    let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::NOW);
    let _ = queue.after(when, work);
}

#[derive(Clone)]
pub(crate) struct OpeningRecovery {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bitrate_kbps: u32,
    pub(crate) fps: u32,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) pause: Option<Arc<AtomicBool>>,
}

impl OpeningRecovery {
    pub(super) fn arm(
        &self,
        target: &Arc<EncoderCallback>,
        buffer: &sys::CapturedBuffer,
        pts_us: u64,
        captured: u64,
    ) {
        if target.opening.delivered.load(Ordering::Acquire) {
            return;
        }
        let picture = Arc::new(Picture {
            settings: self.clone(),
            target: Arc::downgrade(target),
            pts_us,
            captured,
            refreshes: AtomicU32::new(0),
        });
        let image = sys::RetainedBuffer(buffer.clone());
        schedule(GRACE, move || picture.run(image));
    }
}

// Drop the session before releasing the process-wide slot, including when
// the timer finds the stream closed or hardware has already taken over.
struct RefreshSession {
    encoder: VtEncoder,
    image: sys::RetainedBuffer,
    _permit: Permit,
}

struct Picture {
    settings: OpeningRecovery,
    target: Weak<EncoderCallback>,
    pts_us: u64,
    captured: u64,
    refreshes: AtomicU32,
}

impl Picture {
    fn eligible(&self, target: &EncoderCallback, now: u64) -> bool {
        now.saturating_sub(self.captured) <= MAX_AGE_US
            && !target.opening.closed.load(Ordering::Acquire)
            && !target.opening.delivered.load(Ordering::Acquire)
            && !self.settings.stop.load(Ordering::Acquire)
            && !self
                .settings
                .pause
                .as_ref()
                .is_some_and(|p| p.load(Ordering::Acquire))
    }

    fn pending(&self) -> bool {
        self.target
            .upgrade()
            .is_some_and(|t| self.eligible(&t, sys::monotonic_now_us()))
    }

    fn run(self: Arc<Self>, image: sys::RetainedBuffer) {
        if !self.pending() || BUSY.swap(true, Ordering::Acquire) {
            return;
        }
        let permit = Permit;
        let config = &self.settings;
        let Some(encoder) = VtEncoder::software_avc(
            config.width,
            config.height,
            config.bitrate_kbps,
            config.fps,
            self.clone(),
        ) else {
            return;
        };
        if !self.pending() || encoder.encode(&image.0, 0, true).is_err() {
            return;
        }
        // Only the software worker waits. Leave the primary asynchronous.
        encoder.complete_pending();
        if self.target.upgrade().is_some_and(|t| {
            t.opening.recovery_pts.get().is_some() && self.eligible(&t, sys::monotonic_now_us())
        }) {
            self.refresh(
                RefreshSession {
                    encoder,
                    image,
                    _permit: permit,
                },
                1,
            );
        }
    }

    fn refresh(self: Arc<Self>, session: RefreshSession, index: u32) {
        schedule(REFRESH, move || {
            if !self.pending() {
                return;
            }
            let stamp = i64::from(index) * 33_333;
            if session
                .encoder
                .encode(&session.image.0, stamp, false)
                .is_err()
            {
                return;
            }
            session.encoder.complete_pending();
            // Never continue an inter-frame chain after a rejected sample.
            if index < REFRESH_COUNT && self.refreshes.load(Ordering::Acquire) == index {
                self.refresh(session, index + 1);
            }
        });
    }

    fn publish(&self, data: &[u8], keyframe: bool) {
        let Some(target) = self.target.upgrade() else {
            return;
        };
        // This is the same lock the hardware callback holds until it has
        // sent the frame. Do not put a late preview behind a real IDR.
        let Ok(_guard) = target.buffer.lock() else {
            return;
        };
        let now = sys::monotonic_now_us();
        if !self.eligible(&target, now) {
            return;
        }
        let offset = if keyframe {
            if target.opening.recovery_pts.set(self.pts_us).is_err() {
                return;
            }
            0
        } else {
            let sent = self.refreshes.load(Ordering::Relaxed);
            if target.opening.recovery_pts.get() != Some(&self.pts_us)
                || data.len() > MAX_REFRESH_BYTES
                || sent >= REFRESH_COUNT
            {
                return;
            }
            self.refreshes.store(sent + 1, Ordering::Release);
            u64::from(sent + 1)
        };
        target.sink.on_encoded(EncodedFrame {
            data,
            keyframe,
            pts_us: target.stream_pts(self.pts_us.saturating_add(offset)),
            capture_host_us: self.captured,
            send_host_us: now,
        });
        if keyframe {
            tracing::info!(
                elapsed_us = now.saturating_sub(self.captured),
                "oyna_vt_recovery"
            );
        } else {
            tracing::info!(index = offset, bytes = data.len(), "oyna_vt_refresh");
        }
    }
}

// Both sides of the handoff must supply a complete, independent AVC picture.
// In particular, the software SPS/PPS cannot repair a hardware IDR.
pub(super) fn independent_idr(sets: &[&[u8]], units: &[annexb::NalRange], payload: &[u8]) -> bool {
    let codec = WireCodec::H264;
    codec.required_parameter_sets().iter().all(|kind| {
        sets.iter()
            .any(|unit| codec.parameter_set_type(unit) == Some(*kind))
    }) && units.iter().any(|unit| payload[unit.offset] & 0x1f == 5)
        && units
            .last()
            .is_some_and(|unit| unit.offset + unit.length == payload.len())
}

impl sys::VtOutput for Picture {
    fn on_sample(&self, sample: &sys::CMSampleBuffer) {
        if !self.pending() {
            return;
        }
        let codec = WireCodec::H264;
        let keyframe = sys::is_keyframe(sample);
        let Some(encoded) = sys::encoded_sample(sample, codec, keyframe) else {
            return;
        };
        let sets: Vec<_> = encoded.parameter_sets.iter().map(Vec::as_slice).collect();
        let payload = encoded.payload();
        let units = annexb::avcc_nal_ranges(payload, encoded.length_size);
        if keyframe {
            if encoded.pts_us != 0 || !independent_idr(&sets, &units, payload) {
                return;
            }
        } else if payload.len() > MAX_REFRESH_BYTES
            || units
                .last()
                .is_none_or(|unit| unit.offset + unit.length != payload.len())
            || !units.iter().any(|unit| payload[unit.offset] & 0x1f == 1)
        {
            return;
        }
        let mut data = Vec::new();
        annexb::write_access_unit(&mut data, &sets, &units, payload);
        self.publish(&data, keyframe);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::encoder::{DEFAULT_QUALITY_FACTOR, Encoder};
    use crate::timeline::MediaTimeline;
    use oyna_host_engine::FrameSink;
    use std::sync::mpsc;

    type Packet = (u64, bool, Vec<u8>);
    struct Frames(mpsc::Sender<Packet>);
    impl FrameSink for Frames {
        fn on_encoded(&self, frame: EncodedFrame<'_>) {
            self.0
                .send((frame.pts_us, frame.keyframe, frame.data.to_vec()))
                .unwrap();
        }
    }

    fn settings() -> OpeningRecovery {
        OpeningRecovery {
            width: 1114,
            height: 720,
            fps: 30,
            bitrate_kbps: 8_000,
            stop: Arc::new(AtomicBool::new(false)),
            pause: Some(Arc::new(AtomicBool::new(false))),
        }
    }

    fn fixture() -> (Arc<EncoderCallback>, Picture, mpsc::Receiver<Packet>) {
        let (tx, rx) = mpsc::channel();
        let target = Arc::new(EncoderCallback::new(
            Arc::new(Frames(tx)),
            WireCodec::H264,
            MediaTimeline::new(),
        ));
        let picture = Picture {
            settings: settings(),
            target: Arc::downgrade(&target),
            pts_us: 17,
            captured: sys::monotonic_now_us(),
            refreshes: AtomicU32::new(0),
        };
        (target, picture, rx)
    }

    #[test]
    fn handoff_rejects_missing_sets_delta_or_truncated_access_units() {
        let sets: &[&[u8]] = &[&[0x67], &[0x68]];
        let valid = |sets: &[&[u8]], payload: &[u8]| {
            independent_idr(sets, &annexb::avcc_nal_ranges(payload, 1), payload)
        };
        let idr = &[2, 0x65, 0x80];
        assert!(valid(sets, idr));
        assert!(!valid(&sets[..1], idr));
        assert!(!valid(&sets[1..], idr));
        assert!(!valid(sets, &[2, 0x41, 0x80]));
        assert!(!valid(sets, &[2, 0x65, 0x80, 2, 0x65]));
    }

    #[test]
    fn only_one_recovery_may_open_the_timeline() {
        let (target, picture, rx) = fixture();
        assert!(picture.eligible(&target, picture.captured + MAX_AGE_US));
        assert!(!picture.eligible(&target, picture.captured + MAX_AGE_US + 1));
        picture.publish(&[0], false);
        picture.publish(&[1], true);
        picture.publish(&[2], true);
        picture.publish(&[3], false);
        assert_eq!(rx.try_recv().unwrap(), (0, true, vec![1]));
        assert_eq!(rx.try_recv().unwrap(), (1, false, vec![3]));
        assert!(rx.try_recv().is_err());
        assert_eq!(target.timeline.base_us(), Some(17));
        assert!(!target.opening.delivered.load(Ordering::Relaxed));
    }

    #[test]
    fn refreshes_are_bounded_and_end_on_hardware_handoff() {
        let (target, picture, rx) = fixture();
        picture.publish(&[1], true);
        picture.publish(&vec![0; MAX_REFRESH_BYTES + 1], false);
        for _ in 0..10 {
            picture.publish(&[2], false);
        }
        assert_eq!(rx.try_iter().map(|f| f.0).collect::<Vec<_>>(), [0, 1, 2, 3]);
        let (other, picture, rx) = fixture();
        picture.publish(&[1], true);
        other.opening.delivered.store(true, Ordering::Release);
        picture.publish(&[2], false);
        assert_eq!(rx.try_iter().count(), 1);
        assert!(target.opening.recovery_pts.get().is_some());
    }

    #[test]
    fn late_recovery_cannot_publish_after_pause_stop_close_or_hardware_output() {
        for index in 0..4 {
            let (target, picture, rx) = fixture();
            let flag = match index {
                0 => &target.opening.delivered,
                1 => &target.opening.closed,
                2 => &*picture.settings.stop,
                _ => picture.settings.pause.as_deref().unwrap(),
            };
            flag.store(true, Ordering::Release);
            picture.publish(&[1], true);
            assert!(rx.try_recv().is_err());
            assert_eq!(target.timeline.base_us(), None);
        }
        let (target, picture, _) = fixture();
        drop(target);
        assert!(!picture.pending());
    }

    #[test]
    #[ignore = "requires both software and hardware H.264 on macOS"]
    fn software_idr_then_hardware_idr_and_followup_share_one_timeline() {
        let buffer = sys::create_pixel_buffer(1114, 720).unwrap();
        sys::fill_test_pattern(&buffer, 0).unwrap();
        let (tx, rx) = mpsc::channel();
        let pts = 1_000_000;
        let encoder = Encoder::start(
            WireCodec::H264,
            1114,
            720,
            30,
            8_000_000,
            true,
            DEFAULT_QUALITY_FACTOR,
            Arc::new(Frames(tx)),
            MediaTimeline::with_base(pts - 10_000),
        )
        .unwrap();
        // Withhold the hardware submission so software deterministically
        // wins, then submit exactly the same image on the real encoder.
        settings().arm(&encoder.callback, &buffer, pts, sys::monotonic_now_us());
        let timeout = Duration::from_secs(4);
        let soft = rx.recv_timeout(timeout).unwrap();
        encoder.encode(&buffer, pts, sys::monotonic_now_us(), true);
        let mut hard = rx.recv_timeout(timeout).unwrap();
        let mut stamp = soft.0;
        while !hard.1 {
            stamp += 1;
            assert_eq!(hard.0, stamp);
            hard = rx.recv_timeout(timeout).unwrap();
        }
        for (stamp, idr, bytes) in [&soft, &hard] {
            let types = annexb::annexb_nal_types(WireCodec::H264, bytes);
            assert!(
                *idr && [7, 8, 5].iter().all(|n| types.contains(n)),
                "{stamp}: {types:?}"
            );
        }
        encoder.encode(&buffer, pts + 33_333, sys::monotonic_now_us(), false);
        let next = rx.recv_timeout(timeout).unwrap();
        assert_eq!((soft.0, hard.0, next.0), (10_000, 10_004, 43_333));
        encoder.finish();
        assert!(rx.try_recv().is_err());
    }
}
