use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::uplink::UplinkOpener;

use super::command::Command;
use super::queue::CommandQueue;
use super::{SenderError, SenderStats, UPLINK_ERROR_BACKOFF, UPLINK_READ_TIMEOUT};

/// Reads sealed client NACKs from the connected sender socket.
#[derive(Debug)]
pub(super) struct UplinkThread {
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

impl UplinkThread {
    pub(super) fn spawn(
        socket: UdpSocket,
        opener: UplinkOpener,
        queue: Arc<CommandQueue>,
        stats: Arc<SenderStats>,
    ) -> Result<Self, SenderError> {
        socket.set_read_timeout(Some(UPLINK_READ_TIMEOUT))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("opv2-uplink".to_string())
            .spawn(move || uplink_loop(&socket, opener, &queue, &stats, &thread_stop))?;
        Ok(Self { stop, join })
    }

    /// Signals the loop and waits for it; it wakes within one read timeout.
    pub(super) fn stop(self, stats: &SenderStats) {
        self.stop.store(true, Ordering::Release);
        if self.join.join().is_err() {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn uplink_loop(
    socket: &UdpSocket,
    mut opener: UplinkOpener,
    queue: &CommandQueue,
    stats: &SenderStats,
    stop: &AtomicBool,
) {
    // Sealed NACKs are a few hundred bytes; anything longer than a media
    // datagram is not ours and fails authentication after truncation.
    let mut buffer = [0u8; crate::packet::MAX_DATAGRAM_SIZE];
    while !stop.load(Ordering::Acquire) {
        match socket.recv(&mut buffer) {
            Ok(length) => {
                match opener.open(buffer.get(..length).unwrap_or_default(), Instant::now()) {
                    Ok(request) => {
                        stats.uplink_nacks.fetch_add(1, Ordering::Relaxed);
                        if queue.push_control(Command::Nack(request), stats).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        stats.uplink_rejected.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => thread::sleep(UPLINK_ERROR_BACKOFF),
        }
    }
}
