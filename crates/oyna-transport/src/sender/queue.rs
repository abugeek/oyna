use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use super::command::Command;
use super::{SenderError, SenderStats};

/// A slow network or encoder must not make the viewer replay a backlog of
/// stale frames. Controls stay ordered and are retained when possible; when
/// the queue fills, the oldest video frame is evicted. Dropping a frame leaves
/// a frame-id gap, which makes the receiver request a fresh keyframe.
#[derive(Debug)]
pub(super) struct CommandQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
    capacity: usize,
}

#[derive(Debug, Default)]
struct QueueState {
    commands: VecDeque<Command>,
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
        if queue.commands.len() >= self.capacity {
            if let Some(position) = queue
                .commands
                .iter()
                .position(|item| matches!(item, Command::Frame { .. }))
            {
                queue.commands.remove(position);
                stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
            } else {
                queue.commands.pop_front();
                stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
            }
        }
        queue.commands.push_back(command);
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
        if queue.commands.len() >= self.capacity {
            if let Some(position) = queue
                .commands
                .iter()
                .position(|item| matches!(item, Command::Frame { .. }))
            {
                queue.commands.remove(position);
                stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
            } else {
                queue.commands.pop_front();
                stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
            }
        }
        queue.commands.push_back(command);
        self.wake.notify_one();
        Ok(())
    }

    /// Waits up to `timeout` for a command so the sender thread can also run
    /// its idle heartbeat timer.
    pub(super) fn pop_timeout(&self, timeout: Duration) -> PopTimeout {
        let Ok(mut state) = self.state.lock() else {
            return PopTimeout::Closed;
        };
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(command) = state.commands.pop_front() {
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

    pub(super) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.wake.notify_all();
        }
    }
}
