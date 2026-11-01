use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::uplink::{UplinkMessage, UplinkOpener};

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
        input: Arc<super::InputInbox>,
    ) -> Result<Self, SenderError> {
        socket.set_read_timeout(Some(UPLINK_READ_TIMEOUT))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("opv2-uplink".to_string())
            .spawn(move || uplink_loop(&socket, opener, &queue, &stats, &input, &thread_stop))?;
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

/// Shortest datagram that can be ours. A NAT keepalive or stray probe is a
/// byte or two; anything this size or larger is a peer speaking OYN2 and a
/// failure to authenticate it is a real uplink rejection.
const MIN_UPLINK_DATAGRAM: usize = 8;

fn uplink_loop(
    socket: &UdpSocket,
    mut opener: UplinkOpener,
    queue: &CommandQueue,
    stats: &SenderStats,
    input: &super::InputInbox,
    stop: &AtomicBool,
) {
    // Sealed NACKs are a few hundred bytes; anything longer than a media
    // datagram is not ours and fails authentication after truncation.
    let mut buffer = [0u8; crate::packet::MAX_DATAGRAM_SIZE];
    while !stop.load(Ordering::Acquire) {
        match socket.recv(&mut buffer) {
            Ok(length) => {
                match opener.open_any(buffer.get(..length).unwrap_or_default(), Instant::now()) {
                    Ok(UplinkMessage::Nack(request)) => {
                        stats.uplink_nacks.fetch_add(1, Ordering::Relaxed);
                        if queue.push_control(Command::Nack(request), stats).is_err() {
                            break;
                        }
                    }
                    Ok(UplinkMessage::Input(payload)) => {
                        stats.uplink_inputs.fetch_add(1, Ordering::Relaxed);
                        input.push(payload);
                    }
                    Err(_error) => {
                        // Datagrams shorter than an OYN2 header are not ours:
                        // NAT keepalives and stray probes arrive on the sender
                        // port, and counting them as rejected NACKs sent the
                        // rig chasing a key mismatch that did not exist. Only
                        // a datagram that named a session and failed
                        // authentication is an uplink failure.
                        if length >= MIN_UPLINK_DATAGRAM {
                            stats.uplink_rejected.fetch_add(1, Ordering::Relaxed);
                        }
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
