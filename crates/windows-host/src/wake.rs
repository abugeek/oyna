//! Wake-on-LAN details for trusted viewers on Windows hosts (Phase 2 Track B / plan 17 WK2).
//!
//! Queries active network adapters via `GetAdaptersAddresses`, extracting the
//! physical hardware MAC address and computing the IPv4 subnet broadcast address.

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::borrow_as_ptr,
    clippy::cast_lossless,
    clippy::unnecessary_cast,
    clippy::cast_ptr_alignment
)]

#[cfg(target_os = "windows")]
use std::collections::BTreeSet;

use oyna_host_engine::WakeSource;
use oyna_protocol::WakeInterface;

/// The interfaces this Windows host is reachable on, as the `wake` capability wants.
#[derive(Debug, Default)]
pub struct WindowsWake;

impl WakeSource for WindowsWake {
    fn interfaces(&self) -> Vec<WakeInterface> {
        #[cfg(target_os = "windows")]
        {
            query_windows_wake_interfaces()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Vec::new()
        }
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

/// Converts a CIDR prefix length (e.g. 24) to a 4-byte IPv4 subnet mask.
#[must_use]
pub fn prefix_to_netmask(prefix: u8) -> [u8; 4] {
    if prefix == 0 {
        [0, 0, 0, 0]
    } else if prefix >= 32 {
        [255, 255, 255, 255]
    } else {
        (!((1u32 << (32 - prefix)) - 1)).to_be_bytes()
    }
}

#[cfg(target_os = "windows")]
fn query_windows_wake_interfaces() -> Vec<WakeInterface> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_PREFIX, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    const IF_OPER_STATUS_UP: i32 = 1;

    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_INCLUDE_PREFIX;

    let mut size: u32 = 16_384;
    let mut buf: Vec<u8> = vec![0u8; size as usize];

    let mut ret = unsafe {
        GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            core::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };

    if ret == ERROR_BUFFER_OVERFLOW {
        buf.resize(size as usize, 0);
        ret = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                core::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
    }

    if ret != ERROR_SUCCESS {
        tracing::debug!(error_code = ret, "GetAdaptersAddresses failed");
        return Vec::new();
    }

    let mut unique: BTreeSet<([u8; 6], [u8; 4])> = BTreeSet::new();
    let mut curr = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();

    while !curr.is_null() {
        let adapter = unsafe { &*curr };

        if adapter.OperStatus == IF_OPER_STATUS_UP && adapter.PhysicalAddressLength == 6 {
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&adapter.PhysicalAddress[..6]);

            let mut unicast = adapter.FirstUnicastAddress;
            while !unicast.is_null() {
                let u = unsafe { &*unicast };
                let sockaddr = u.Address.lpSockaddr;
                if !sockaddr.is_null() && unsafe { (*sockaddr).sa_family } == AF_INET as u16 {
                    let sin = sockaddr.cast::<SOCKADDR_IN>();
                    let ip_bytes = unsafe { (*sin).sin_addr.S_un.S_addr.to_ne_bytes() };
                    let netmask = prefix_to_netmask(u.OnLinkPrefixLength);
                    let broadcast = broadcast_of(ip_bytes, netmask);

                    if broadcast != [255, 255, 255, 255]
                        && broadcast != ip_bytes
                        && ip_bytes != [127, 0, 0, 1]
                    {
                        unique.insert((mac, broadcast));
                    }
                }
                unicast = unsafe { (*unicast).Next };
            }
        }
        curr = adapter.Next;
    }

    unique
        .into_iter()
        .map(|(mac, broadcast)| WakeInterface { mac, broadcast })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_to_netmask_computes_correct_masks() {
        assert_eq!(prefix_to_netmask(0), [0, 0, 0, 0]);
        assert_eq!(prefix_to_netmask(8), [255, 0, 0, 0]);
        assert_eq!(prefix_to_netmask(16), [255, 255, 0, 0]);
        assert_eq!(prefix_to_netmask(24), [255, 255, 255, 0]);
        assert_eq!(prefix_to_netmask(25), [255, 255, 255, 128]);
        assert_eq!(prefix_to_netmask(30), [255, 255, 255, 252]);
        assert_eq!(prefix_to_netmask(32), [255, 255, 255, 255]);
        assert_eq!(prefix_to_netmask(33), [255, 255, 255, 255]);
    }

    #[test]
    fn broadcast_of_calculates_subnet_broadcast() {
        assert_eq!(
            broadcast_of([192, 168, 1, 42], [255, 255, 255, 0]),
            [192, 168, 1, 255]
        );
        assert_eq!(
            broadcast_of([10, 0, 5, 9], [255, 255, 0, 0]),
            [10, 0, 255, 255]
        );
        assert_eq!(
            broadcast_of([172, 16, 20, 100], [255, 255, 255, 128]),
            [172, 16, 20, 127]
        );
    }
}
