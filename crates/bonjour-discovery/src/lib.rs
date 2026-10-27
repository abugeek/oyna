//! Dual-Mode Discovery Engine (Bonjour mDNS + Fast /24 Port 5900 Banner Prober)
//! with multi-NIC deduplication and local loopback guard.

pub mod advertiser;
pub use advertiser::HostAdvertiser;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream as StdTcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

pub const RFB_MDNS_SERVICE: &str = "_rfb._tcp.local.";
pub const ORCHARD_MDNS_SERVICE: &str = "_orchardpane._tcp.local.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredMac {
    pub instance_name: String,
    pub hostname: String,
    pub ip: String,
    pub port: u16,
    pub rtt_ms: Option<f64>,
    pub is_apple_screen_sharing: bool,
    #[serde(default)]
    pub alternate_ips: Vec<String>,
}

pub type DiscoveredPeer = DiscoveredMac;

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
        .trim_end_matches("._rfb._tcp.local")
        .trim_end_matches("._orchardpane._tcp.local")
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

/// Browses `_rfb._tcp` until `timeout` elapses, returning the resolved
/// services that have at least one non-local address.
///
/// The receive is awaited on the async runtime rather than a blocking
/// `recv_timeout`: the old implementation polled a channel synchronously, so a
/// scan held the worker thread for its whole duration and starved every other
/// task (timers, IPC, frames) on that worker.
async fn browse_rfb_services(
    local_ips: &HashSet<IpAddr>,
    timeout: Duration,
) -> Vec<mdns_sd::ServiceInfo> {
    let mut services = Vec::new();
    let Ok(mdns) = ServiceDaemon::new() else {
        return services;
    };
    let Ok(receiver) = mdns.browse(RFB_MDNS_SERVICE) else {
        if let Err(error) = mdns.shutdown() {
            tracing::debug!(?error, "mdns.shutdown failed");
        }
        return services;
    };

    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, receiver.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                let has_remote = info
                    .get_addresses()
                    .iter()
                    .any(|ip| !local_ips.contains(ip));
                if has_remote {
                    services.push(info);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::debug!(?error, "mDNS receiver closed during discovery");
                break;
            }
            Err(_) => break,
        }
    }
    if let Err(error) = mdns.shutdown() {
        tracing::debug!(?error, "mdns.shutdown failed");
    }
    services
}

pub async fn scan_mac_minis(timeout_ms: u64) -> Vec<DiscoveredMac> {
    let local_ips = get_local_ip_set();
    let mut seen_ips: HashSet<IpAddr> = HashSet::new();
    let mut by_canonical_key: HashMap<String, DiscoveredMac> = HashMap::new();

    // 1. Bonjour mDNS Browse Phase
    let services = browse_rfb_services(&local_ips, Duration::from_millis(timeout_ms)).await;
    for info in services {
        let remote_addrs: Vec<IpAddr> = info
            .get_addresses()
            .iter()
            .copied()
            .filter(|ip| !local_ips.contains(ip))
            .collect();

        if remote_addrs.is_empty() {
            continue;
        }

        for ip in &remote_addrs {
            seen_ips.insert(*ip);
        }

        let port = info.get_port();
        if let Some(primary_ip) = pick_primary_ip(&remote_addrs) {
            let primary_ip_str = primary_ip.to_string();
            let (rtt_ms, is_apple) = probe_rfb_banner(&primary_ip_str, port).await;

            let clean_instance = clean_service_fullname(info.get_fullname());
            let raw_host = info.get_hostname().trim_end_matches('.');
            let canonical_key = if raw_host.is_empty() {
                primary_ip_str.clone()
            } else {
                raw_host.to_lowercase()
            };

            let alternate_ips: Vec<String> = remote_addrs
                .iter()
                .filter(|ip| **ip != primary_ip)
                .map(ToString::to_string)
                .collect();

            let peer = DiscoveredMac {
                instance_name: clean_instance,
                hostname: raw_host.to_string(),
                ip: primary_ip_str,
                port,
                rtt_ms,
                is_apple_screen_sharing: is_apple,
                alternate_ips,
            };

            // Merge if canonical key exists
            if let Some(existing) = by_canonical_key.get_mut(&canonical_key) {
                if peer.rtt_ms.unwrap_or(9999.0) < existing.rtt_ms.unwrap_or(9999.0) {
                    *existing = peer;
                }
            } else {
                by_canonical_key.insert(canonical_key, peer);
            }
        }
    }

    // 2. Subnet /24 Prober Phase (Bounded concurrency)
    if let Some(prefix) = detect_local_ipv4_prefix() {
        let semaphore = Arc::new(Semaphore::new(48));
        let mut tasks = Vec::with_capacity(254);

        for host_byte in 1..=254u8 {
            let ip_str = format!("{prefix}.{host_byte}");
            if let Ok(parsed) = ip_str.parse::<IpAddr>()
                && (local_ips.contains(&parsed) || seen_ips.contains(&parsed))
            {
                continue;
            }

            let sem = Arc::clone(&semaphore);
            tasks.push(tokio::spawn(async move {
                let Ok(_permit) = sem.acquire().await else {
                    return None;
                };
                let (rtt, is_apple) = probe_rfb_banner(&ip_str, 5900).await;
                rtt.map(|ms| DiscoveredMac {
                    instance_name: if is_apple {
                        format!("macOS Screen Sharing ({ip_str})")
                    } else {
                        format!("RFB Server ({ip_str})")
                    },
                    hostname: ip_str.clone(),
                    ip: ip_str,
                    port: 5900,
                    rtt_ms: Some(ms),
                    is_apple_screen_sharing: is_apple,
                    alternate_ips: Vec::new(),
                })
            }));
        }

        for t in tasks {
            if let Ok(Some(peer)) = t.await {
                let key = peer.ip.clone();
                by_canonical_key.entry(key).or_insert(peer);
            }
        }
    }

    let mut list: Vec<DiscoveredMac> = by_canonical_key.into_values().collect();
    list.sort_by(|a, b| a.ip.cmp(&b.ip));
    list
}

/// A Mac running the OrchardStream host, as advertised over Bonjour.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchardHost {
    pub name: String,
    pub ip: String,
    pub port: u16,
    #[serde(default)]
    pub codecs: Vec<String>,
    /// `pinned-tls13` for a paired host, `legacy` for a plaintext host.
    #[serde(default)]
    pub security: String,
    /// Convenience flag derived from `security`.
    #[serde(default)]
    pub paired: bool,
    /// Advertised feature names such as `audio`, `clipboard`, and `displays`.
    #[serde(default)]
    pub features: Vec<String>,
}

/// Browses `_orchardpane._tcp`, the service the Swift host advertises.
///
/// This is deliberately separate from [`scan_mac_minis`]: that one browses
/// `_rfb._tcp` and also probes port 5900, which is the RFB path. OrchardStream
/// listens on its own port and may not expose Screen Sharing at all.
///
/// This function is synchronous and blocks its calling thread for up to
/// `timeout_ms` plus a short /24 port sweep; call it from `spawn_blocking`, not
/// from an async worker.
pub fn scan_orchard_hosts(timeout_ms: u64) -> Vec<OrchardHost> {
    let local_ips = get_local_ip_set();
    let mut hosts: Vec<OrchardHost> = Vec::new();

    let Ok(mdns) = ServiceDaemon::new() else {
        return hosts;
    };
    let Ok(receiver) = mdns.browse(ORCHARD_MDNS_SERVICE) else {
        if let Err(error) = mdns.shutdown() {
            tracing::debug!(?error, "mdns.shutdown failed");
        }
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

            hosts.push(OrchardHost {
                name,
                ip,
                port,
                codecs,
                paired: security == "pinned-tls13",
                security,
                features,
            });
        }
    }

    if let Err(error) = mdns.shutdown() {
        tracing::debug!(?error, "mdns.shutdown failed");
    }

    // Some APs deliver multicast in one direction only (or block wired-to-
    // wireless mDNS). A short TCP sweep for the default OrchardStream port
    // gives the viewer a fallback that does not depend on multicast.
    hosts.extend(probe_orchard_ports(&local_ips, &hosts));
    hosts.sort_by(|a, b| a.ip.cmp(&b.ip));
    hosts
}

fn probe_orchard_ports(local_ips: &HashSet<IpAddr>, existing: &[OrchardHost]) -> Vec<OrchardHost> {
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
    let found = Arc::new(Mutex::new(Vec::<OrchardHost>::new()));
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
                        guard.push(OrchardHost {
                            name: format!("OrchardStream Host ({ip})"),
                            ip: ip.clone(),
                            port: 5901,
                            codecs: Vec::new(),
                            security: "legacy".to_string(),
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

pub async fn probe_rfb_banner(ip: &str, port: u16) -> (Option<f64>, bool) {
    let Ok(addr) = format!("{ip}:{port}").parse::<SocketAddr>() else {
        return (None, false);
    };
    let start = Instant::now();
    let Ok(Ok(mut stream)) =
        tokio::time::timeout(Duration::from_millis(180), TcpStream::connect(addr)).await
    else {
        return (None, false);
    };
    let rtt = start.elapsed().as_secs_f64() * 1000.0;
    let mut banner = [0u8; 12];
    let is_apple = match tokio::time::timeout(
        Duration::from_millis(150),
        stream.read_exact(&mut banner),
    )
    .await
    {
        Ok(Ok(_)) => String::from_utf8_lossy(&banner).contains("003.889"),
        _ => false,
    };
    (Some((rtt * 10.0).round() / 10.0), is_apple)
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

/// Merges candidate discovered peers into an existing map, deduplicating
/// by canonical hostname, IP, and alternate IPs while picking the lowest RTT.
pub fn merge_discovered_peers<S: ::std::hash::BuildHasher>(
    existing: &mut HashMap<String, DiscoveredMac, S>,
    candidates: Vec<DiscoveredMac>,
) {
    for candidate in candidates {
        let key = if candidate.hostname.is_empty() {
            candidate.ip.clone()
        } else {
            candidate.hostname.to_lowercase()
        };

        if let Some(prev) = existing.get_mut(&key) {
            if candidate.rtt_ms.unwrap_or(9999.0) < prev.rtt_ms.unwrap_or(9999.0) {
                let mut alt = prev.alternate_ips.clone();
                if !alt.contains(&prev.ip) && prev.ip != candidate.ip {
                    alt.push(prev.ip.clone());
                }
                *prev = candidate;
                prev.alternate_ips.extend(alt);
            } else if !prev.alternate_ips.contains(&candidate.ip) && prev.ip != candidate.ip {
                prev.alternate_ips.push(candidate.ip);
            }
        } else {
            let mut merged = false;
            for prev in existing.values_mut() {
                if prev.ip == candidate.ip || prev.alternate_ips.contains(&candidate.ip) {
                    if !prev.alternate_ips.contains(&candidate.ip) && prev.ip != candidate.ip {
                        prev.alternate_ips.push(candidate.ip.clone());
                    }
                    merged = true;
                    break;
                }
            }
            if !merged {
                existing.insert(key, candidate);
            }
        }
    }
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
            clean_service_fullname("My MacBook Pro._rfb._tcp.local."),
            "My MacBook Pro"
        );
        assert_eq!(
            clean_service_fullname("Studio-PC._orchardpane._tcp.local."),
            "Studio-PC"
        );
    }

    /// A discovery scan must not monopolise the async worker it runs on.
    ///
    /// The pre-fix implementation polled `receiver.recv_timeout` in a loop
    /// inside an `async fn`, so the busy-poll held the worker thread for the
    /// whole timeout and any co-scheduled task (timers, IPC, frame dispatch)
    /// only resumed afterwards.
    #[tokio::test(flavor = "current_thread")]
    async fn test_browse_rfb_services_does_not_starve_the_async_worker() {
        const BROWSE_TIMEOUT: Duration = Duration::from_millis(800);
        const CONCURRENT_SLEEP: Duration = Duration::from_millis(30);

        let local_ips = get_local_ip_set();
        let browse =
            tokio::spawn(async move { browse_rfb_services(&local_ips, BROWSE_TIMEOUT).await });

        let started = Instant::now();
        tokio::time::sleep(CONCURRENT_SLEEP).await;
        let concurrent_latency = started.elapsed();

        let services = browse.await.unwrap_or_default();
        let browse_duration = started.elapsed();

        // Guard against a vacuous pass: if the mDNS daemon could not start the
        // browse returns immediately and the starvation scenario never ran.
        assert!(
            browse_duration >= BROWSE_TIMEOUT / 2,
            "browse returned in {browse_duration:?}, so the block never ran ({} services)",
            services.len()
        );
        assert!(
            concurrent_latency < Duration::from_millis(200),
            "concurrent task was starved for {concurrent_latency:?} while discovery polled mDNS"
        );
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_deduplicate_mdns_ipv6_and_subnet_ipv4() {
        let mut map = HashMap::new();
        let mdns_peer = DiscoveredMac {
            instance_name: "Studio Workstation".into(),
            hostname: "workstation.local".into(),
            ip: "192.168.1.42".into(),
            port: 5900,
            rtt_ms: Some(0.8),
            is_apple_screen_sharing: true,
            alternate_ips: vec!["fe80::123".into()],
        };
        let subnet_peer = DiscoveredMac {
            instance_name: "RFB Server (192.168.1.42)".into(),
            hostname: "192.168.1.42".into(),
            ip: "192.168.1.42".into(),
            port: 5900,
            rtt_ms: Some(1.2),
            is_apple_screen_sharing: true,
            alternate_ips: vec![],
        };

        merge_discovered_peers(&mut map, vec![mdns_peer, subnet_peer]);
        assert_eq!(map.len(), 1);
        let merged = map.values().next().expect("peer");
        assert_eq!(merged.instance_name, "Studio Workstation");
        assert_eq!(merged.ip, "192.168.1.42");
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_multi_homed_host_deduplication() {
        let mut map = HashMap::new();
        let ethernet = DiscoveredMac {
            instance_name: "Studio Mac".into(),
            hostname: "studio-mac.local".into(),
            ip: "192.168.1.42".into(),
            port: 5900,
            rtt_ms: Some(0.4),
            is_apple_screen_sharing: true,
            alternate_ips: vec![],
        };
        let wifi = DiscoveredMac {
            instance_name: "Studio Mac".into(),
            hostname: "studio-mac.local".into(),
            ip: "192.168.1.43".into(),
            port: 5900,
            rtt_ms: Some(2.1),
            is_apple_screen_sharing: true,
            alternate_ips: vec![],
        };

        merge_discovered_peers(&mut map, vec![ethernet, wifi]);
        assert_eq!(map.len(), 1);
        let merged = map.values().next().expect("peer");
        assert_eq!(merged.ip, "192.168.1.42");
        assert!(merged.alternate_ips.contains(&"192.168.1.43".to_string()));
    }
}
