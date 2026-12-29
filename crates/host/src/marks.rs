//! A bounded, lossy path to the native overlay. No events enter the input sink.
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

static ENABLED: AtomicBool = AtomicBool::new(false);
static POINTS: Mutex<VecDeque<(Instant, u64)>> = Mutex::new(VecDeque::new());

/// Host preference. Disabling also discards pending marks.
pub fn enable_marks(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on && let Ok(mut queue) = POINTS.lock() {
        queue.clear();
    }
}

/// Low 32 bits are x/y, then command, display index and the viewer's drawing tag.
#[must_use]
pub fn take_mark() -> u64 {
    if let Ok(mut queue) = POINTS.lock() {
        while let Some((time, value)) = queue.pop_front() {
            if time.elapsed() < Duration::from_millis(500) {
                return value;
            }
        }
    }
    0
}

#[derive(Default, Debug)]
pub(crate) struct Stroke {
    last: Option<Instant>,
    started: Option<Instant>,
    tag: u64,
}

impl Stroke {
    pub(crate) fn point(&mut self, viewer: u64, display: usize, kind: u8, point: u32) {
        if !ENABLED.load(Ordering::Relaxed) || display > 255 {
            return;
        }
        let now = Instant::now();
        if kind != 35
            && self
                .last
                .is_some_and(|at| now.duration_since(at) < Duration::from_millis(8))
        {
            return;
        }
        if kind == 34
            && self
                .started
                .is_none_or(|start| now.duration_since(start) > Duration::from_secs(10))
        {
            return;
        }
        self.last = Some(now);
        self.tag = (viewer << 48) | (display as u64) << 40;
        if kind == 33 {
            self.started = Some(now);
        }
        if kind == 35 {
            self.started = None;
        }
        self.emit(kind, point);
    }

    fn emit(&self, kind: u8, point: u32) {
        if let Ok(mut queue) = POINTS.lock() {
            if queue.len() >= 128 {
                queue.pop_front();
            }
            queue.push_back((
                Instant::now(),
                self.tag | (u64::from(kind) << 32) | u64::from(point),
            ));
        }
    }
}
impl Drop for Stroke {
    fn drop(&mut self) {
        if self.started.is_some() {
            self.emit(35, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marks_are_bounded_and_disabling_discards_pending_events() {
        enable_marks(true);
        let mut stroke = Stroke::default();
        stroke.point(2, 0, 34, 123);
        assert_eq!(take_mark(), 0);
        stroke.point(2, 0, 33, 0x1234_5678);
        assert_eq!(take_mark(), (2_u64 << 48) | (33_u64 << 32) | 0x1234_5678);
        for _ in 0..512 {
            stroke.point(2, 0, 35, 0);
        }
        let mut count = 0;
        while take_mark() != 0 {
            count += 1;
        }
        assert_eq!(count, 128);
        stroke.point(2, 0, 35, 0);
        enable_marks(false);
        stroke.point(2, 0, 33, 123);
        assert_eq!(take_mark(), 0);
    }
}
