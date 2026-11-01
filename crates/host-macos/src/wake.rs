//! Wake-on-LAN details for trusted viewers (plan 17, WK2).
//!
//! The engine asks for the interfaces a magic packet can be sent from and puts
//! them in the capabilities document for a device session only. This module
//! turns the BSD interface table into a MAC and subnet broadcast address;
//! [`crate::sys::ipv4_interfaces`] is the platform call.
//!
//! Wired Ethernet is the reliable path; a Mac mini on Wi-Fi only wakes when a
//! sleep proxy (an Apple TV, HomePod or AirPort) answers for it.

use std::collections::BTreeSet;

use oyna_host_engine::WakeSource;
use oyna_protocol::WakeInterface;

/// The interfaces this Mac is reachable on, as the `wake` capability wants.
#[derive(Debug, Default)]
pub struct MacWake;

impl WakeSource for MacWake {
    fn interfaces(&self) -> Vec<WakeInterface> {
        // Two IPv4 addresses on one interface produce the same broadcast and
        // MAC, so the set removes duplicates; the order is stable because the
        // address bytes are part of the key.
        let mut unique: BTreeSet<([u8; 6], [u8; 4])> = BTreeSet::new();
        for interface in crate::sys::ipv4_interfaces() {
            let broadcast = broadcast_of(interface.address, interface.netmask);
            if broadcast == [255, 255, 255, 255] || broadcast == interface.address {
                // A /32 (or an all-ones mask) has no subnet broadcast to send
                // to; the viewer still tries 255.255.255.255 on its own.
                continue;
            }
            tracing::debug!(interface = %interface.name, "interface is wakeable");
            unique.insert((interface.mac, broadcast));
        }
        unique
            .into_iter()
            .map(|(mac, broadcast)| WakeInterface { mac, broadcast })
            .collect()
    }
}

/// IPv4 subnet broadcast: the address with every host bit set.
#[must_use]
pub fn broadcast_of(address: [u8; 4], netmask: [u8; 4]) -> [u8; 4] {
    [
        address[0] | !netmask[0],
        address[1] | !netmask[1],
        address[2] | !netmask[2],
        address[3] | !netmask[3],
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_class_c_broadcast_sets_the_host_bits() {
        assert_eq!(
            broadcast_of([192, 168, 1, 42], [255, 255, 255, 0]),
            [192, 168, 1, 255]
        );
        assert_eq!(
            broadcast_of([10, 0, 5, 9], [255, 255, 0, 0]),
            [10, 0, 255, 255]
        );
        // A /32 has no broadcast of its own.
        assert_eq!(
            broadcast_of([192, 168, 1, 42], [255, 255, 255, 255]),
            [192, 168, 1, 42]
        );
        // The all-ones global broadcast is not a subnet broadcast.
        assert_eq!(
            broadcast_of([0, 0, 0, 0], [0, 0, 0, 0]),
            [255, 255, 255, 255]
        );
    }
}
