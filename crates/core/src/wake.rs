//! The wake packet: the fixed magic packet and where it is sent (plan 17).
//!
//! Pure data, no sockets: the viewer sends these with its retry schedule
//! (`oyna_viewer::wake`), and a shell without the viewer, such as a phone,
//! sends them once from its own socket.

use std::net::{Ipv4Addr, SocketAddr};

use crate::WakeDetails;

/// Six `FF` bytes plus sixteen copies of the six-byte MAC.
pub const MAGIC_PACKET_LEN: usize = 6 + (16 * 6);
/// UDP ports a wake-capable host listens on.
pub const WAKE_PORTS: [u16; 2] = [9, 7];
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
    pub fn from_details(details: &WakeDetails) -> Vec<Self> {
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

/// Sends the magic packet for `details` now, three rounds `100 ms` apart, from
/// an ephemeral broadcast socket, and returns how many datagrams went out.
///
/// Blocking, about 200 ms: a shell calls it off its main thread. It only sends;
/// connecting afterwards, with backoff, is the caller's (the viewer's
/// `wake_and_connect`, or the shell's own "Waking…" then connect).
///
/// # Errors
///
/// [`std::io::ErrorKind::NotFound`] when the details hold no usable interface,
/// or the operating system's reason when the socket cannot be opened or no
/// datagram could be sent. A single refused datagram does not stop the rest.
pub fn send_now(details: &WakeDetails) -> std::io::Result<usize> {
    let datagrams = datagrams(&WakeTarget::from_details(details));
    if datagrams.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this device has no stored wake details",
        ));
    }
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let mut sent = 0usize;
    let mut last_error = None;
    for round in 0..SEND_NOW_ROUNDS {
        for datagram in &datagrams {
            match socket.send_to(&datagram.bytes, datagram.target) {
                Ok(_) => sent += 1,
                Err(error) => {
                    tracing::warn!(%error, target = %datagram.target, "magic packet failed");
                    last_error = Some(error);
                }
            }
        }
        if round + 1 < SEND_NOW_ROUNDS {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    match (sent, last_error) {
        (0, Some(error)) => Err(error),
        _ => Ok(sent),
    }
}

/// Rounds [`send_now`] sends, matching the viewer's `WAKE_ROUNDS`.
const SEND_NOW_ROUNDS: u8 = 3;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WakeInterface;

    #[test]
    fn send_now_refuses_details_with_no_usable_interface() {
        let details = WakeDetails {
            interfaces: vec![WakeInterface {
                mac: "not a mac".to_owned(),
                broadcast: "192.168.1.255".to_owned(),
            }],
        };
        let error = send_now(&details).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn datagrams_cover_subnet_and_global_broadcast_on_both_ports() {
        let targets = [WakeTarget {
            mac: [1, 2, 3, 4, 5, 6],
            broadcast: Ipv4Addr::new(10, 0, 0, 255),
        }];
        let sent = datagrams(&targets);
        assert_eq!(sent.len(), 4);
        assert!(
            sent.iter()
                .all(|d| d.bytes == magic_packet([1, 2, 3, 4, 5, 6]))
        );
    }
}
