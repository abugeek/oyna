use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use super::command::Command;
use super::{SenderError, SenderStats};

/// A slow network or encoder must not make the viewer replay a backlog of
/// stale frames. Controls stay ordered and are retained when possible.
///
/// Nothing after a dropped frame can be decoded until the next keyframe, so when
/// the queue fills, everything waiting is dropped and frames are refused until a
/// keyframe comes. The host has to make one then: the receiver sees no gap, and
/// its own request may be stuck on the same bad link. A keyframe also replaces
/// whatever still waits, which nobody needs any more.
#[derive(Debug)]
pub(super) struct CommandQueue {
    state: Mutex<QueueState>,
    control_count: AtomicUsize,
    wake: Condvar,
    capacity: usize,
}

const CONTROL_QUEUE_CAPACITY: usize = 256;

#[derive(Debug, Default)]
struct QueueState {
    controls: VecDeque<Command>,
    frames: VecDeque<Command>,
    /// A frame was dropped and no keyframe has come since.
    broken: bool,
    closed: bool,
}

#[derive(Debug)]
pub(super) enum PopTimeout {
    Command(Command),
    Timeout,
    Closed,
}

impl CommandQueue {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(QueueState::default()),
            control_count: AtomicUsize::new(0),
            wake: Condvar::new(),
            capacity: capacity.max(1),
        }
    }

    pub(super) fn push_frame(
        &self,
        command: Command,
        stats: &SenderStats,
    ) -> Result<(), SenderError> {
        let mut queue = self.state.lock().map_err(|_| SenderError::Closed)?;
        if queue.closed {
            return Err(SenderError::Closed);
        }
        let keyframe = matches!(command, Command::Frame { keyframe: true, .. });
        if keyframe || queue.frames.len() >= self.capacity {
            let waiting = u64::try_from(queue.frames.len()).unwrap_or(u64::MAX);
            stats.dropped_frames.fetch_add(waiting, Ordering::Relaxed);
            queue.frames.clear();
            queue.broken = !keyframe;
        }
        if queue.broken {
            stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
            return Err(SenderError::QueueFull);
        }
        queue.frames.push_back(command);
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn push_control(
        &self,
        command: Command,
        stats: &SenderStats,
    ) -> Result<(), SenderError> {
        let mut queue = self.state.lock().map_err(|_| SenderError::Closed)?;
        if queue.closed {
            return Err(SenderError::Closed);
        }
        if queue.controls.len() >= CONTROL_QUEUE_CAPACITY {
            queue.controls.pop_front();
            stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
        }
        queue.controls.push_back(command);
        self.control_count
            .store(queue.controls.len(), Ordering::Release);
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn try_pop_control(&self) -> Option<Command> {
        // Fast path: avoid acquiring the queue mutex on every paced packet
        // when no control commands are pending.
        if self.control_count.load(Ordering::Acquire) == 0 {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        let cmd = state.controls.pop_front();
        self.control_count
            .store(state.controls.len(), Ordering::Release);
        cmd
    }

    /// Waits up to `timeout` for a command so the sender thread can also run
    /// its idle heartbeat timer.
    #[cfg(test)]
    pub(super) fn pop_timeout(&self, timeout: Duration) -> PopTimeout {
        self.pop_timeout_with_frames(timeout, true)
    }

    /// Waits up to `timeout` for a control command, or a frame when `allow_frame`
    /// is true. Controls (audio, NACKs, bitrate/FEC updates) always take priority
    /// over queued video frames.
    pub(super) fn pop_timeout_with_frames(
        &self,
        timeout: Duration,
        allow_frame: bool,
    ) -> PopTimeout {
        let Ok(mut state) = self.state.lock() else {
            return PopTimeout::Closed;
        };
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(command) = state.controls.pop_front() {
                self.control_count
                    .store(state.controls.len(), Ordering::Release);
                return PopTimeout::Command(command);
            }
            if allow_frame && let Some(command) = state.frames.pop_front() {
                return PopTimeout::Command(command);
            }
            if state.closed {
                return PopTimeout::Closed;
            }
            let now = Instant::now();
            if now >= deadline {
                return PopTimeout::Timeout;
            }
            let remaining = deadline.saturating_duration_since(now);
            state = match self.wake.wait_timeout(state, remaining) {
                Ok((state, _)) => state,
                Err(_) => return PopTimeout::Closed,
            };
        }
    }

    /// Whether the next frame is a keyframe. It is always the first one: it
    /// replaced what waited before it.
    pub(super) fn keyframe_waits(&self) -> bool {
        self.state.lock().is_ok_and(|state| {
            matches!(
                state.frames.front(),
                Some(Command::Frame { keyframe: true, .. })
            )
        })
    }

    pub(super) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.wake.notify_all();
        }
    }
}
