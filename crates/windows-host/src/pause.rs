//! Pause for every session this host serves: the sharing banner's Pause.
//!
//! While paused, encoded video and captured audio are dropped before they
//! reach the session, so viewers keep the last picture and hear nothing.
//! Resuming asks every running capture for a keyframe and holds back
//! anything before it, so the viewer's decoder never sees a frame that
//! refers to one it never got.
//!
//! One host runs per process, so the flag is process-wide.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use oyna_host_engine::{EncodedFrame, FrameSink};

static PAUSED: AtomicBool = AtomicBool::new(false);

/// Keyframe request flags of the captures that are running now.
static KEYFRAME_FLAGS: Mutex<Vec<Weak<AtomicBool>>> = Mutex::new(Vec::new());

/// Whether sharing is paused.
#[must_use]
pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// Pauses or resumes every session.
pub fn set_paused(paused: bool) {
    let was = PAUSED.swap(paused, Ordering::SeqCst);
    if was == paused {
        return;
    }
    tracing::info!(paused, "sharing pause changed");
    if paused {
        return;
    }
    // A still screen produces no frames, so ask now instead of waiting for
    // the first frame after the pause.
    match KEYFRAME_FLAGS.lock() {
        Ok(mut flags) => flags.retain(|flag| {
            flag.upgrade().is_some_and(|flag| {
                flag.store(true, Ordering::SeqCst);
                true
            })
        }),
        Err(error) => tracing::warn!(%error, "pause: keyframe list is poisoned"),
    }
}

/// Wraps a capture's frame sink so it honours [`set_paused`].
pub fn pausing_sink(
    inner: Arc<dyn FrameSink>,
    force_keyframe: &Arc<AtomicBool>,
) -> Arc<dyn FrameSink> {
    match KEYFRAME_FLAGS.lock() {
        Ok(mut flags) => {
            flags.retain(|flag| flag.strong_count() > 0);
            flags.push(Arc::downgrade(force_keyframe));
        }
        Err(error) => tracing::warn!(%error, "pause: keyframe list is poisoned"),
    }
    Arc::new(PausingSink {
        inner,
        force_keyframe: Arc::clone(force_keyframe),
        waiting_for_keyframe: AtomicBool::new(is_paused()),
    })
}

struct PausingSink {
    inner: Arc<dyn FrameSink>,
    force_keyframe: Arc<AtomicBool>,
    /// Set while paused, cleared by the first keyframe after resuming.
    waiting_for_keyframe: AtomicBool,
}

impl FrameSink for PausingSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        if is_paused() {
            self.waiting_for_keyframe.store(true, Ordering::Relaxed);
            return;
        }
        if self.waiting_for_keyframe.load(Ordering::Relaxed) {
            if !frame.keyframe {
                self.force_keyframe.store(true, Ordering::SeqCst);
                return;
            }
            self.waiting_for_keyframe.store(false, Ordering::Relaxed);
        }
        self.inner.on_encoded(frame);
    }
}
