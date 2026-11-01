//! OynaStream host discovery (Bonjour mDNS + /24 port probe) with a local loopback guard.

pub mod advertiser;
pub use advertiser::HostAdvertiser;

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream as StdTcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

pub const OYNA_MDNS_SERVICE: &str = "_oyna._tcp.local.";

/// Stop a daemon and wait for its shutdown acknowledgement.
///
/// `ServiceDaemon::shutdown` sends an ack on a channel whose receiver must stay
/// alive until the daemon thread exits. Dropping it immediately makes mdns-sd
/// log `exit: failed to send response of shutdown` at ERROR level on every scan.
fn shutdown_mdns(daemon: &ServiceDaemon) {
    match daemon.shutdown() {
        Ok(receiver) => {
            if let Err(error) = receiver.recv_timeout(Duration::from_secs(1)) {
                tracing::debug!(?error, "mdns shutdown acknowledgement not received");
            }
        }
        Err(error) => tracing::debug!(?error, "mdns.shutdown failed"),
    }
}

/// Returns all local IPv4 and IPv6 addresses across all network interfaces,
/// including loopback addresses and the primary outbound route address.
pub fn get_local_ip_set() -> HashSet<IpAddr> {
    let mut ips = HashSet::new();
    ips.insert(IpAddr::V4(Ipv4Addr::LOCALHOST));
    ips.insert(IpAddr::V6(Ipv6Addr::LOCALHOST));

    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            ips.insert(iface.addr.ip());
        }
    }

    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(addr) = sock.local_addr()
    {
        ips.insert(addr.ip());
    }

    ips
}

/// Checks whether a host string refers to the local machine.
pub fn is_local_address(host: &str) -> bool {
    let trimmed = host.trim().trim_end_matches('.').to_lowercase();
    if trimmed == "localhost" || trimmed == "127.0.0.1" || trimmed == "::1" || trimmed == "0.0.0.0"
    {
        return true;
    }

    let local_ips = get_local_ip_set();
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return local_ips.contains(&ip);
    }

    // Check against local computer hostname
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            let iface_name = iface.name.to_lowercase();
            if iface_name == trimmed {
                return true;
            }
        }
    }

    // Check system hostname if resolvable
    if let Ok(addrs) = format!("{trimmed}:0").parse::<SocketAddr>()
        && local_ips.contains(&addrs.ip())
    {
        return true;
    }

    false
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostAddressInfo {
    pub name: String,
    pub ip: String,
    pub is_vpn_or_tailscale: bool,
}

/// Retrieves all routable IPv4 addresses for this machine, distinguishing
/// local LAN adapters from Tailscale/ZeroTier/VPN adapters.
pub fn get_host_addresses() -> Vec<HostAddressInfo> {
    let mut results = Vec::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            let ip = iface.addr.ip();
            if ip.is_loopback() {
                continue;
            }
            if let std::net::IpAddr::V4(ipv4) = ip {
                let name = iface.name.clone();
                let lower = name.to_lowercase();
                let is_tailscale_or_vpn = lower.contains("tailscale")
                    || lower.contains("zerotier")
                    || lower.contains("tun")
                    || lower.contains("tap")
                    || lower.contains("vpn")
                    || ipv4.octets()[0] == 100;
                results.push(HostAddressInfo {
                    name,
                    ip: ipv4.to_string(),
                    is_vpn_or_tailscale: is_tailscale_or_vpn,
                });
            }
        }
    }
    results
}

/// Cleans mDNS service suffix from full service instance names.
pub fn clean_service_fullname(fullname: &str) -> String {
    let clean = fullname
        .trim_end_matches('.')
        .trim_end_matches("._oyna._tcp.local")
        .trim_end_matches('.');
    if clean.is_empty() {
        fullname.to_string()
    } else {
        clean.to_string()
    }
}

/// Selects the best primary IP from a list of addresses (preferring routable IPv4).
pub fn pick_primary_ip(addrs: &[IpAddr]) -> Option<IpAddr> {
    // 1. Non-loopback, non-link-local IPv4
    for &addr in addrs {
        if let IpAddr::V4(v4) = addr
            && !v4.is_loopback()
            && !v4.is_link_local()
        {
            return Some(addr);
        }
    }
    // 2. Global / ULA IPv6
    for &addr in addrs {
        if let IpAddr::V6(v6) = addr
            && !v6.is_loopback()
            && !v6.is_unicast_link_local()
        {
            return Some(addr);
        }
    }
    // 3. Any other IPv4
    for &addr in addrs {
        if addr.is_ipv4() {
            return Some(addr);
        }
    }
    // 4. Any other IPv6
    addrs.first().copied()
}

/// A Mac running the OynaStream host, as advertised over Bonjour.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OynaHost {
    pub name: String,
    pub ip: String,
    pub port: u16,
    #[serde(default)]
    pub codecs: Vec<String>,
    /// `pinned-tls13` for a paired host, `legacy` for a plaintext host.
    #[serde(default)]
    pub security: String,
    /// The TXT `role` value: `host` for an ordinary host, `loginwindow` for
    /// the login-window helper, `unknown` for a host found only by the TCP
    /// fallback (which cannot read TXT). Plan 14 PR2 adds the key to the Swift
    /// advertiser; until then every mDNS host reads as `host`.
    #[serde(default = "default_role")]
    pub role: String,
    /// Convenience flag derived from `security`.
    #[serde(default)]
    pub paired: bool,
    /// Advertised feature names such as `audio`, `clipboard`, and `displays`.
    #[serde(default)]
    pub features: Vec<String>,
}

/// The role of a host that advertises no `role` TXT key.
fn default_role() -> String {
    "host".to_owned()
}

/// Browses `_oyna._tcp`, the service OynaStream hosts advertise.
pub fn scan_oyna_hosts(timeout_ms: u64) -> Vec<OynaHost> {
    let local_ips = get_local_ip_set();
    let mut hosts: Vec<OynaHost> = Vec::new();

    let Ok(mdns) = ServiceDaemon::new() else {
        return hosts;
    };
    let Ok(receiver) = mdns.browse(OYNA_MDNS_SERVICE) else {
        shutdown_mdns(&mdns);
        return hosts;
    };

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Ok(ServiceEvent::ServiceResolved(info)) =
            receiver.recv_timeout(Duration::from_millis(80))
        {
            let remote_addrs: Vec<IpAddr> = info
                .get_addresses()
                .iter()
                .copied()
                .filter(|ip| !local_ips.contains(ip))
                .collect();
            let Some(ip) = pick_primary_ip(&remote_addrs) else {
                continue;
            };
            let ip = ip.to_string();
            let port = info.get_port();
            if hosts.iter().any(|host| host.ip == ip && host.port == port) {
                continue;
            }

            let name = info
                .get_property_val_str("name")
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || clean_service_fullname(info.get_fullname()),
                    str::to_string,
                );
            let codecs: Vec<String> = info
                .get_property_val_str("codec")
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|codec| !codec.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let security = info
                .get_property_val_str("security")
                .unwrap_or("legacy")
                .to_string();
            let role = info
                .get_property_val_str("role")
                .filter(|role| !role.is_empty())
                .unwrap_or("host")
                .to_string();
            let features = info
                .get_property_val_str("features")
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|feature| !feature.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();

            hosts.push(OynaHost {
                name,
                ip,
                port,
                codecs,
                paired: security == "pinned-tls13",
                security,
                role,
                features,
            });
        }
    }

    shutdown_mdns(&mdns);

    // Some APs deliver multicast in one direction only (or block wired-to-
    // wireless mDNS). A short TCP sweep for the default OynaStream port
    // gives the viewer a fallback that does not depend on multicast.
    hosts.extend(probe_oyna_ports(&local_ips, &hosts));
    hosts.sort_by(|a, b| a.ip.cmp(&b.ip));
    hosts
}

fn probe_oyna_ports(local_ips: &HashSet<IpAddr>, existing: &[OynaHost]) -> Vec<OynaHost> {
    let Some(prefix) = detect_local_ipv4_prefix() else {
        return Vec::new();
    };
    let local_ips = Arc::new(local_ips.clone());
    let seen: Arc<HashSet<(String, u16)>> = Arc::new(
        existing
            .iter()
            .map(|host| (host.ip.clone(), host.port))
            .collect(),
    );
    let ips: Arc<Vec<String>> = Arc::new(
        (1..=254u8)
            .map(|host_byte| format!("{prefix}.{host_byte}"))
            .collect(),
    );
    let next = Arc::new(AtomicUsize::new(0));
    let found = Arc::new(Mutex::new(Vec::<OynaHost>::new()));
    let workers = 48.min(ips.len().max(1));

    thread::scope(|scope| {
        for _ in 0..workers {
            let ips = Arc::clone(&ips);
            let local_ips = Arc::clone(&local_ips);
            let seen = Arc::clone(&seen);
            let next = Arc::clone(&next);
            let found = Arc::clone(&found);
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(ip) = ips.get(index) else {
                        break;
                    };
                    let Ok(parsed) = ip.parse::<IpAddr>() else {
                        continue;
                    };
                    if local_ips.contains(&parsed) || seen.contains(&(ip.clone(), 5901)) {
                        continue;
                    }
                    let Ok(addr) = format!("{ip}:5901").parse::<SocketAddr>() else {
                        continue;
                    };
                    if StdTcpStream::connect_timeout(&addr, Duration::from_millis(220)).is_ok()
                        && let Ok(mut guard) = found.lock()
                    {
                        guard.push(OynaHost {
                            name: format!("OynaStream Host ({ip})"),
                            ip: ip.clone(),
                            port: 5901,
                            codecs: Vec::new(),
                            // An open TCP port does not reveal whether TLS/PIN
                            // pairing is required. Only mDNS can establish that.
                            security: "unknown".to_string(),
                            role: "unknown".to_string(),
                            paired: false,
                            features: Vec::new(),
                        });
                    }
                }
            });
        }
    });

    let mut hosts = found.lock().map(|guard| guard.clone()).unwrap_or_default();
    hosts.sort_by(|a, b| a.ip.cmp(&b.ip));
    hosts
}

fn detect_local_ipv4_prefix() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
        let octets = v4.ip().octets();
        return Some(format!("{}.{}.{}", octets[0], octets[1], octets[2]));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_local_ip_set_contains_loopback_and_primary_nic() {
        let local_ips = get_local_ip_set();
        assert!(local_ips.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(local_ips.contains(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(is_local_address("127.0.0.1"));
        assert!(is_local_address("localhost"));
        assert!(is_local_address("::1"));
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_pick_primary_ip_prefers_routable_ipv4() {
        let fe80: IpAddr = "fe80::1ff:fe00:1".parse().unwrap();
        let ipv4: IpAddr = "192.168.1.42".parse().unwrap();
        let addrs = vec![fe80, ipv4];
        let primary = pick_primary_ip(&addrs);
        assert_eq!(primary, Some(ipv4));
    }

    #[test]
    fn test_clean_service_fullname() {
        assert_eq!(
            clean_service_fullname("Studio-PC._oyna._tcp.local."),
            "Studio-PC"
        );
    }

    #[test]
    fn a_host_without_a_txt_role_reads_as_host() {
        assert_eq!(default_role(), "host");
        assert_eq!(clean_service_fullname("Mac._oyna._tcp.local"), "Mac");
    }
}
