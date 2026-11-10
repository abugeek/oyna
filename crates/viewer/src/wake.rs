//! Waking a sleeping host: the magic packet, the fan-out to both wake ports,
//! and wake-then-connect with backoff (plan 17, WK4).
//!
//! A trusted host's capabilities may carry a `wake` object; the viewer stores
//! it with the device record (see [`crate::HostWake`] and `oyna_core`'s
//! `TrustedDevice::wake`). When that host stops answering, a shell builds a
//! [`WakeTarget`] list from the stored details and calls
//! [`wake_and_connect`], which:
//!
//! 1. sends the fixed magic packet (6 × `FF` plus 16 × the MAC) to each
//!    interface's subnet broadcast and to `255.255.255.255`, on UDP ports 9 and
//!    7, three times `100 ms` apart;
//! 2. retries the normal connection with exponential backoff (250 ms, 500 ms,
//!    1 s, 2 s, then 4 s) until the caller's timeout, 30 s by default.
//!
//! Wired Ethernet is the reliable path. A Mac mini on Wi-Fi only wakes when a
//! sleep proxy (an Apple TV, HomePod or AirPort) answers for it; after the
//! timeout the shell says so. This module has no UI and no wording; it reports
//! typed [`WakeProgress`] values.
//!
//! # Verification
//!
//! [`magic_packet`], [`datagrams`] and [`send_wake`] are tested with a fake
//! socket and paused tokio time, and [`RetryPlan`] with a fake clock, so the
//! packet bytes and the retry schedule are pinned without a sleeping Mac.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::connect::{ConnectRequest, ViewerRuntime};
use crate::error::ViewerError;
use crate::session::SessionHandle;
use crate::sink::{HostWake, SessionSink};

/// Six `FF` bytes plus sixteen copies of the six-byte MAC.
pub const MAGIC_PACKET_LEN: usize = 6 + (16 * 6);
/// UDP ports a wake-capable host listens on.
pub const WAKE_PORTS: [u16; 2] = [9, 7];
/// How many times the magic packet is sent.
pub const WAKE_ROUNDS: u8 = 3;
/// Gap between the rounds.
pub const ROUND_INTERVAL: Duration = Duration::from_millis(100);
/// The plan's default budget for waking and connecting.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// First wait between connection attempts.
pub const FIRST_RETRY_DELAY: Duration = oyna_policy::RECONNECT_FIRST_DELAY;
/// Ceiling for the exponential backoff.
pub const MAX_RETRY_DELAY: Duration = oyna_policy::RECONNECT_MAX_DELAY;
/// The global broadcast, sent alongside the subnet broadcast.
const GLOBAL_BROADCAST: Ipv4Addr = Ipv4Addr::BROADCAST;

/// The magic packet for one hardware address.
#[must_use]
pub fn magic_packet(mac: [u8; 6]) -> [u8; MAGIC_PACKET_LEN] {
    let mut packet = [0xff; MAGIC_PACKET_LEN];
    let (copies, _) = packet[6..].as_chunks_mut::<6>();
    for copy in copies {
        *copy = mac;
    }
    packet
}

/// One interface a host can be woken on, parsed from its stored details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeTarget {
    /// Hardware address of the host's interface.
    pub mac: [u8; 6],
    /// The interface's IPv4 subnet broadcast address.
    pub broadcast: Ipv4Addr,
}

impl WakeTarget {
    /// Parses the stored details, skipping entries with an unreadable MAC or
    /// broadcast and duplicates.
    #[must_use]
    pub fn from_details(details: &oyna_core::WakeDetails) -> Vec<Self> {
        let mut targets = Vec::new();
        for interface in &details.interfaces {
            let (Some(mac), Some(broadcast)) = (interface.mac_bytes(), interface.broadcast_v4())
            else {
                tracing::warn!("ignoring a stored wake interface with an unreadable address");
                continue;
            };
            let target = Self { mac, broadcast };
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        targets
    }
}

/// One datagram the magic-packet fan-out sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeDatagram {
    /// The fixed 102-byte magic packet.
    pub bytes: [u8; MAGIC_PACKET_LEN],
    /// Where it goes: a subnet broadcast or `255.255.255.255`, port 9 or 7.
    pub target: SocketAddr,
}

/// The fan-out for these interfaces: one packet per broadcast address and
/// port. A broadcast of `255.255.255.255` is not sent twice.
#[must_use]
pub fn datagrams(targets: &[WakeTarget]) -> Vec<WakeDatagram> {
    let mut output = Vec::with_capacity(targets.len() * 4);
    for target in targets {
        let bytes = magic_packet(target.mac);
        let mut addresses = vec![target.broadcast];
        if target.broadcast != GLOBAL_BROADCAST {
            addresses.push(GLOBAL_BROADCAST);
        }
        for address in addresses {
            for port in WAKE_PORTS {
                let datagram = WakeDatagram {
                    bytes,
                    target: SocketAddr::new(address.into(), port),
                };
                if !output.contains(&datagram) {
                    output.push(datagram);
                }
            }
        }
    }
    output
}

/// Where magic packets leave the viewer.
///
/// A trait rather than a `UdpSocket` so the fan-out and the three rounds can be
/// tested with a recorder and no network.
pub trait WakeSender: Send + Sync + std::fmt::Debug {
    /// Sends one datagram. A broadcast needs the socket's `SO_BROADCAST`.
    fn send_to(&self, bytes: &[u8], target: SocketAddr) -> io::Result<()>;
}

/// The real sender: an ephemeral UDP socket with broadcast enabled.
#[derive(Debug)]
pub struct UdpWakeSender {
    socket: UdpSocket,
}

impl UdpWakeSender {
    /// Binds `0.0.0.0:0` and enables broadcast.
    ///
    /// # Errors
    ///
    /// The operating system's reason when the socket cannot be created.
    pub fn bind() -> io::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        socket.set_broadcast(true)?;
        Ok(Self { socket })
    }
}

impl WakeSender for UdpWakeSender {
    fn send_to(&self, bytes: &[u8], target: SocketAddr) -> io::Result<()> {
        self.socket.send_to(bytes, target).map(|_| ())
    }
}

/// Everything a shell may show while waking.
///
/// The shell owns the wording ("Waking Mac mini…", "Couldn't wake it. Is it on
/// Ethernet, or is a home hub available?"); these are the states and counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeProgress {
    /// A round of magic packets is going out.
    Sending {
        /// Zero-based round, 0 to 2.
        round: u8,
        /// Datagrams in one round.
        datagrams: usize,
    },
    /// All rounds are done; `sent` is how many datagrams the OS accepted.
    Sent {
        /// Datagrams accepted across the three rounds.
        sent: usize,
    },
    /// A connection attempt is starting.
    Connecting {
        /// One-based attempt number.
        attempt: u32,
        /// Time since the wake started.
        elapsed: Duration,
    },
    /// The attempt failed; the next one waits `delay`.
    Waiting {
        /// Attempt that just failed.
        attempt: u32,
        /// Backoff before the next attempt.
        delay: Duration,
        /// Time since the wake started.
        elapsed: Duration,
    },
    /// The host answered and the session is open.
    Connected {
        /// Attempt that succeeded.
        attempt: u32,
        /// Time since the wake started.
        elapsed: Duration,
    },
    /// The host answered and refused in a way retrying cannot change.
    Refused {
        /// Attempt that was refused.
        attempt: u32,
        /// Time since the wake started.
        elapsed: Duration,
    },
    /// The budget is spent without a session.
    GaveUp {
        /// Attempts made.
        attempts: u32,
        /// Time since the wake started.
        elapsed: Duration,
    },
}

/// Receives [`WakeProgress`] values.
pub trait WakeReporter: Send + Sync {
    /// Called once per state change.
    fn progress(&self, progress: WakeProgress);
}

impl<F> WakeReporter for F
where
    F: Fn(WakeProgress) + Send + Sync,
{
    fn progress(&self, progress: WakeProgress) {
        self(progress);
    }
}

/// A reporter that drops everything, for callers with no progress surface.
#[derive(Debug, Default)]
pub struct NoProgress;

impl WakeReporter for NoProgress {
    fn progress(&self, _progress: WakeProgress) {}
}

/// Why waking failed.
#[derive(Debug, thiserror::Error)]
pub enum WakeError {
    /// The stored device record has no usable interface.
    #[error("this host has no stored wake details")]
    NoTargets,
    /// The magic-packet socket could not be opened.
    #[error("could not open a UDP socket for the magic packet: {0}")]
    Socket(#[from] io::Error),
    /// The budget was spent before the host answered.
    #[error("the host did not answer within {after:?} after {attempts} attempts: {last}")]
    TimedOut {
        /// Total time spent.
        after: Duration,
        /// Connection attempts made.
        attempts: u32,
        /// The last connection error, as the viewer would show it.
        last: String,
    },
    /// The host answered and refused; retrying cannot help.
    #[error(transparent)]
    Refused(#[from] ViewerError),
}

/// Sends the magic packet to every interface, three rounds `100 ms` apart.
///
/// # Errors
///
/// [`WakeError::NoTargets`] when there is nowhere to send. A datagram the OS
/// refuses is logged and does not stop the other sends or the rounds.
pub async fn send_wake(
    sender: &dyn WakeSender,
    targets: &[WakeTarget],
    reporter: &dyn WakeReporter,
) -> Result<usize, WakeError> {
    let datagrams = datagrams(targets);
    if datagrams.is_empty() {
        return Err(WakeError::NoTargets);
    }
    let mut sent = 0usize;
    for round in 0..WAKE_ROUNDS {
        reporter.progress(WakeProgress::Sending {
            round,
            datagrams: datagrams.len(),
        });
        for datagram in &datagrams {
            match sender.send_to(&datagram.bytes, datagram.target) {
                Ok(()) => sent += 1,
                Err(error) => {
                    tracing::warn!(%error, target = %datagram.target, "magic packet failed");
                }
            }
        }
        if round + 1 < WAKE_ROUNDS {
            tokio::time::sleep(ROUND_INTERVAL).await;
        }
    }
    reporter.progress(WakeProgress::Sent { sent });
    Ok(sent)
}

/// When the connection attempts happen, relative to the start of the wake.
///
/// The first attempt is immediate. Each failure doubles the wait, starting at
/// [`FIRST_RETRY_DELAY`] and capped at [`MAX_RETRY_DELAY`], and no attempt is
/// scheduled if waiting would pass the deadline. Kept free of tokio so a test
/// drives it with a fake clock.
#[derive(Debug, Clone, Copy)]
pub struct RetryPlan {
    deadline: Instant,
    delay: Duration,
}

impl RetryPlan {
    /// A plan whose deadline is `timeout` from `now`.
    #[must_use]
    pub fn new(now: Instant, timeout: Duration) -> Self {
        Self {
            deadline: now + timeout,
            delay: FIRST_RETRY_DELAY,
        }
    }

    /// The wait before the next attempt, or `None` when the budget is spent.
    pub fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        let next = now.checked_add(self.delay)?;
        if next > self.deadline {
            return None;
        }
        let delay = self.delay;
        self.delay = (delay * 2).min(MAX_RETRY_DELAY);
        Some(delay)
    }
}

/// Wakes the host in `details`, then connects, retrying until `timeout`.
///
/// `timeout` covers the magic-packet rounds as well as the connection
/// attempts; use [`DEFAULT_TIMEOUT`] for the plan's 30 s. Progress is reported
/// through `reporter`; a shell may ignore it with [`NoProgress`].
///
/// # Errors
///
/// [`WakeError::NoTargets`] when nothing usable is stored,
/// [`WakeError::Socket`] when the sender cannot bind, [`WakeError::Refused`]
/// when the host answers with a refusal no retry can change (bad codec, wrong
/// identity, busy), and [`WakeError::TimedOut`] when the budget is spent.
pub async fn wake_and_connect(
    runtime: &ViewerRuntime,
    request: &ConnectRequest,
    details: &oyna_core::WakeDetails,
    sink: Arc<dyn SessionSink>,
    timeout: Duration,
    reporter: &dyn WakeReporter,
) -> Result<SessionHandle, WakeError> {
    let targets = WakeTarget::from_details(details);
    if targets.is_empty() {
        return Err(WakeError::NoTargets);
    }
    let sender = UdpWakeSender::bind()?;
    wake_and_connect_with(runtime, request, &targets, sink, timeout, &sender, reporter).await
}

/// [`wake_and_connect`] with the sender supplied, which the tests use.
#[allow(clippy::too_many_arguments)]
async fn wake_and_connect_with(
    runtime: &ViewerRuntime,
    request: &ConnectRequest,
    targets: &[WakeTarget],
    sink: Arc<dyn SessionSink>,
    timeout: Duration,
    sender: &dyn WakeSender,
    reporter: &dyn WakeReporter,
) -> Result<SessionHandle, WakeError> {
    let started = Instant::now();
    send_wake(sender, targets, reporter).await?;
    let mut plan = RetryPlan::new(started, timeout);
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        reporter.progress(WakeProgress::Connecting {
            attempt: attempts,
            elapsed: started.elapsed(),
        });
        let last = match runtime.connect(request, Arc::clone(&sink)).await {
            Ok(handle) => {
                let elapsed = started.elapsed();
                tracing::info!(attempts, ?elapsed, "the host woke and the session opened");
                reporter.progress(WakeProgress::Connected {
                    attempt: attempts,
                    elapsed,
                });
                return Ok(handle);
            }
            Err(error) if is_permanent(&error) => {
                tracing::warn!(%error, "the host answered but refused; not retrying");
                reporter.progress(WakeProgress::Refused {
                    attempt: attempts,
                    elapsed: started.elapsed(),
                });
                return Err(WakeError::Refused(error));
            }
            Err(error) => {
                tracing::debug!(attempts, %error, "the host is not awake yet");
                error.to_string()
            }
        };
        let Some(delay) = plan.next_delay(Instant::now()) else {
            let elapsed = started.elapsed();
            tracing::info!(attempts, ?elapsed, "gave up waking the host");
            reporter.progress(WakeProgress::GaveUp { attempts, elapsed });
            return Err(WakeError::TimedOut {
                after: elapsed,
                attempts,
                last,
            });
        };
        reporter.progress(WakeProgress::Waiting {
            attempt: attempts,
            delay,
            elapsed: started.elapsed(),
        });
        tokio::time::sleep(delay).await;
    }
}

/// Whether a connect error means the host is awake and saying no.
fn is_permanent(error: &ViewerError) -> bool {
    matches!(
        error,
        ViewerError::Rejected { .. }
            | ViewerError::Authentication { .. }
            | ViewerError::NoIdentity { .. }
            | ViewerError::InvalidRequest { .. }
    )
}

/// The stored form of a parsed `wake` capability.
#[must_use]
pub fn stored_details(wake: &HostWake) -> oyna_core::WakeDetails {
    oyna_core::WakeDetails {
        interfaces: wake
            .interfaces
            .iter()
            .map(|interface| oyna_core::WakeInterface {
                mac: interface.mac.clone(),
                broadcast: interface.broadcast.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const MAC: [u8; 6] = [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56];

    /// A clock a test advances by hand.
    struct FakeClock(Instant);

    impl FakeClock {
        fn new() -> Self {
            Self(Instant::now())
        }

        fn advance(&mut self, duration: Duration) {
            self.0 += duration;
        }
    }

    #[derive(Debug, Default)]
    struct RecordingSender {
        sent: Mutex<Vec<(Vec<u8>, SocketAddr)>>,
    }

    impl WakeSender for RecordingSender {
        fn send_to(&self, bytes: &[u8], target: SocketAddr) -> io::Result<()> {
            self.sent.lock().unwrap().push((bytes.to_vec(), target));
            Ok(())
        }
    }

    #[test]
    fn the_magic_packet_is_six_ff_then_sixteen_macs() {
        let packet = magic_packet(MAC);
        assert_eq!(packet.len(), 102);
        assert_eq!(&packet[..6], &[0xff; 6]);
        for copy in 0..16 {
            let start = 6 + copy * 6;
            assert_eq!(&packet[start..start + 6], &MAC, "copy {copy}");
        }
        // A different MAC changes every copy, not the header.
        let other = magic_packet([1, 2, 3, 4, 5, 6]);
        assert_eq!(&other[..6], &[0xff; 6]);
        assert_eq!(&other[6..12], &[1, 2, 3, 4, 5, 6]);
        assert_ne!(packet, other);
    }

    #[test]
    fn details_parse_into_targets_and_bad_entries_are_skipped() {
        let details = oyna_core::WakeDetails {
            interfaces: vec![
                oyna_core::WakeInterface {
                    mac: "3c:22:fb:12:34:56".to_owned(),
                    broadcast: "192.168.1.255".to_owned(),
                },
                // The same interface again: one target.
                oyna_core::WakeInterface {
                    mac: "3c:22:fb:12:34:56".to_owned(),
                    broadcast: "192.168.1.255".to_owned(),
                },
                oyna_core::WakeInterface {
                    mac: "not-a-mac".to_owned(),
                    broadcast: "192.168.1.255".to_owned(),
                },
                oyna_core::WakeInterface {
                    mac: "00:1b:63:00:00:01".to_owned(),
                    broadcast: "not-an-address".to_owned(),
                },
            ],
        };
        let targets = WakeTarget::from_details(&details);
        assert_eq!(
            targets,
            vec![WakeTarget {
                mac: MAC,
                broadcast: Ipv4Addr::new(192, 168, 1, 255),
            }]
        );
        assert_eq!(
            WakeTarget::from_details(&oyna_core::WakeDetails::default()),
            Vec::new()
        );
    }

    #[test]
    fn the_fan_out_covers_both_ports_and_both_broadcasts() {
        let local = WakeTarget {
            mac: MAC,
            broadcast: Ipv4Addr::new(192, 168, 1, 255),
        };
        let packets = datagrams(&[local]);
        assert_eq!(packets.len(), 4);
        let targets: Vec<String> = packets.iter().map(|d| d.target.to_string()).collect();
        assert_eq!(
            targets,
            [
                "192.168.1.255:9",
                "192.168.1.255:7",
                "255.255.255.255:9",
                "255.255.255.255:7"
            ]
        );
        assert!(packets.iter().all(|d| d.bytes == magic_packet(MAC)));

        // A stored global broadcast is not sent twice.
        let global = WakeTarget {
            mac: MAC,
            broadcast: GLOBAL_BROADCAST,
        };
        assert_eq!(datagrams(&[global]).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_packet_goes_three_times_one_hundred_ms_apart() {
        let sender = RecordingSender::default();
        let targets = [WakeTarget {
            mac: MAC,
            broadcast: Ipv4Addr::new(192, 168, 1, 255),
        }];
        let progress = Arc::new(Mutex::new(Vec::new()));
        let reporter = {
            let progress = Arc::clone(&progress);
            move |event: WakeProgress| progress.lock().unwrap().push(event)
        };
        let sent = send_wake(&sender, &targets, &reporter).await.expect("sent");
        assert_eq!(sent, 12, "four targets times three rounds");
        let seen = sender.sent.lock().unwrap();
        assert_eq!(seen.len(), 12);
        assert_eq!(seen[0].0, magic_packet(MAC).to_vec());
        assert_eq!(seen[0].1.to_string(), "192.168.1.255:9");
        assert_eq!(seen[3].1.to_string(), "255.255.255.255:7");
        let events = progress.lock().unwrap();
        assert_eq!(
            events.first(),
            Some(&WakeProgress::Sending {
                round: 0,
                datagrams: 4
            })
        );
        assert_eq!(events.last(), Some(&WakeProgress::Sent { sent: 12 }));
    }

    #[test]
    fn the_retry_schedule_backs_off_and_stops_at_the_deadline() {
        let mut clock = FakeClock::new();
        let start = clock.0;
        let mut plan = RetryPlan::new(start, DEFAULT_TIMEOUT);
        let mut offsets = vec![Duration::ZERO];
        while let Some(delay) = plan.next_delay(clock.0) {
            clock.advance(delay);
            offsets.push(clock.0.duration_since(start));
        }
        assert_eq!(
            offsets,
            vec![
                Duration::ZERO,
                Duration::from_millis(250),
                Duration::from_millis(750),
                Duration::from_millis(1_750),
                Duration::from_millis(3_750),
                Duration::from_millis(7_750),
                Duration::from_millis(11_750),
                Duration::from_millis(15_750),
                Duration::from_millis(19_750),
                Duration::from_millis(23_750),
                Duration::from_millis(27_750),
            ]
        );
        // The backoff doubles from 250 ms to a 4 s cap and stays there.
        let mut plan = RetryPlan::new(start, Duration::from_secs(60));
        let mut delays = Vec::new();
        let mut now = start;
        while let Some(delay) = plan.next_delay(now) {
            now += delay;
            delays.push(delay);
        }
        assert_eq!(
            &delays[..5],
            &[
                Duration::from_millis(250),
                Duration::from_millis(500),
                Duration::from_millis(1_000),
                Duration::from_millis(2_000),
                Duration::from_millis(4_000),
            ]
        );
        assert!(delays[5..].iter().all(|d| *d == MAX_RETRY_DELAY));
        let mut plan = RetryPlan::new(start, Duration::ZERO);
        assert!(
            plan.next_delay(start).is_none(),
            "no attempt past the budget"
        );
    }

    #[test]
    fn a_refusal_no_retry_can_change_is_permanent() {
        assert!(is_permanent(&ViewerError::Rejected {
            reason: crate::error::Rejection::Busy,
        }));
        assert!(is_permanent(&ViewerError::Authentication {
            address: "host:5901".to_owned(),
            detail: "unknown device".to_owned(),
        }));
        assert!(!is_permanent(&ViewerError::Timeout {
            address: "host:5901".to_owned(),
        }));
        assert!(!is_permanent(&ViewerError::Handshake {
            address: "host:5901".to_owned(),
            detail: "closed".to_owned(),
        }));
    }
}
