//! OynaStream host discovery (Bonjour mDNS + /24 port probe) with a local loopback guard.

#[cfg(feature = "mdns")]
pub mod advertiser;
pub mod broadcast;
#[cfg(feature = "mdns")]
pub mod drop;
#[cfg(feature = "mdns")]
pub use advertiser::{Advertisement, HostAdvertiser, TXT_VERSION};
pub use broadcast::{
    BroadcastAdvertisement, BroadcastResponder, OYNA_DISCOVERY_PORT, PROBE_MAGIC,
    PROBE_RESPONSE_PREFIX, ProbePayload, probe_broadcast, probe_broadcast_on_port,
};

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

#[cfg(feature = "mdns")]
use mdns_sd::{ServiceDaemon, ServiceEvent, instance_name_unescaped};
use oyna_core::{neutral_label, rid_from_hex};
use serde::{Deserialize, Serialize};
#[cfg(feature = "mdns")]
use std::{
    net::TcpStream as StdTcpStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const OYNA_MDNS_SERVICE: &str = "_oyna._tcp.local.";

#[cfg(feature = "mdns")]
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

/// A host running OynaStream, as advertised over Bonjour.
///
/// Plan 14 section A trimmed the advertisement to what a stranger may know.
/// The fields that used to come from TXT (`codecs`, `paired`, `features`) are
/// kept so existing consumers compile, but a modern host advertises none of
/// them and they stay empty; the handshake is where they are learned. `name`
/// is the neutral label ("Computer · 7F2K") whenever the host publishes a
/// `rid`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OynaHost {
    /// A neutral label, never the owner's machine name.
    pub name: String,
    pub ip: String,
    pub port: u16,
    /// Always empty from a plan 14 host: codecs come from the capabilities
    /// document after the handshake.
    #[serde(default)]
    pub codecs: Vec<String>,
    /// `pinned-tls13` or `legacy` when an old host still advertises it;
    /// `unknown` otherwise, because mDNS no longer says. The handshake decides.
    #[serde(default)]
    pub security: String,
    /// The TXT `role` value: `host` for an ordinary host, `loginwindow` for
    /// the login-window helper, `unknown` for a host found only by the TCP
    /// fallback (which cannot read TXT).
    #[serde(default = "default_role")]
    pub role: String,
    /// Convenience flag derived from `security`. Never set from a plan 14
    /// advertisement; it no longer says whether pairing is required.
    #[serde(default)]
    pub paired: bool,
    /// Always empty from a plan 14 host: capabilities are learned after the
    /// handshake, and inventing them here would be a claim the scan cannot
    /// support.
    #[serde(default)]
    pub features: Vec<String>,
    /// Today's resolvable id as 16 lowercase hex characters (plan 14 A). A
    /// trusted viewer compares it with today's and yesterday's value for every
    /// device it trusts; a stranger can only see that it changes daily.
    #[serde(default)]
    pub rid: Option<String>,
    /// The TXT `state` value: `ready` or `busy`. `None` from an old host or
    /// the TCP fallback.
    #[serde(default)]
    pub state: Option<String>,
    /// The trusted device behind this scan, as 32 hex characters, once
    /// [`resolve_trusted_hosts`] has matched the `rid`. `None` for a stranger:
    /// the map from an anonymous advertisement to a named device exists only
    /// on a device that trusts the host and holds its advertising key.
    ///
    /// The advertising key itself is deliberately **not** on this value: it
    /// must never reach a serialized scan, a log or another app's UI.
    #[serde(default)]
    pub device_id: Option<String>,
    /// From the broadcast fallback: takes Drops, and whether from everyone
    /// nearby. `None` from Bonjour, where [`drop::scan_drop_targets`] looks.
    #[serde(default)]
    pub drop: Option<bool>,
}

/// Suppress our own advertisement even when its address missed the local snapshot.
pub fn remove_own_hosts(
    hosts: &mut Vec<OynaHost>,
    own: &oyna_core::AdvertisingKey,
    now: std::time::SystemTime,
) {
    if allow_localhost_discovery() {
        return;
    }
    let expected = own.expected_rids(now);
    hosts.retain(|host| {
        !host
            .rid
            .as_deref()
            .and_then(rid_from_hex)
            .is_some_and(|rid| expected.iter().any(|id| id.bytes == rid))
    });
}

/// Turns anonymous scans into the names this device already knows (plan 14 A).
///
/// For every scan whose `rid` matches today's or yesterday's value for a
/// trusted device, the neutral "Computer · 7F2K" name is replaced by the name
/// the person chose for that device, `device_id` is filled for the emblem, and
/// `paired` becomes true. A stranger's scan is left exactly as it was.
///
/// The viewer owns when to call this; the core stores the keys on the device
/// records (type 29 `ADV_KEY`). Returns whether any scan was resolved.
pub fn resolve_trusted_hosts(
    hosts: &mut [OynaHost],
    devices: &[oyna_core::TrustedDevice],
    now: std::time::SystemTime,
) -> bool {
    let mut resolved = false;
    for host in hosts {
        let Some(rid) = host.rid.as_deref().and_then(rid_from_hex) else {
            continue;
        };
        let Some(device) = oyna_core::advertising::resolve(devices, &rid, now) else {
            continue;
        };
        host.name.clone_from(&device.name);
        host.device_id = Some(device.device_id().to_string());
        host.paired = true;
        "trusted-device".clone_into(&mut host.security);
        resolved = true;
    }
    resolved
}

/// The role of a host that advertises no `role` TXT key.
fn default_role() -> String {
    "host".to_owned()
}

/// The name a stranger sees for this scan.
///
/// A host that publishes a `rid` gets the neutral "Computer · 7F2K" label:
/// the scanner cannot know the platform from an anonymous advertisement, and
/// guessing "Mac" from the role would be a lie. An old host has no `rid`, so
/// its instance name is all there is (plan 14 calls that out: old builds leak).
fn scanned_name(rid: Option<&[u8; oyna_core::RID_LEN]>, instance: &str) -> String {
    rid.map_or_else(|| instance.to_owned(), |rid| neutral_label("Computer", rid))
}

/// Returns whether localhost/loopback discovery is enabled via
/// `OYNA_ALLOW_LOCALHOST_DISCOVERY=1|true`.
pub(crate) fn allow_localhost_discovery() -> bool {
    std::env::var_os("OYNA_ALLOW_LOCALHOST_DISCOVERY").is_some_and(|v| v == "1" || v == "true")
}

/// Parses `OYNA_SELF_PORT` as a `u16` if set, used to exclude the current
/// process when localhost discovery is enabled.
pub(crate) fn self_port_from_env() -> Option<u16> {
    std::env::var("OYNA_SELF_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
}

pub(crate) fn is_self_host<S: std::hash::BuildHasher>(
    ip: IpAddr,
    port: u16,
    local_ips: &HashSet<IpAddr, S>,
    self_port: Option<u16>,
) -> bool {
    self_port == Some(port) && (ip.is_loopback() || local_ips.contains(&ip))
}

/// Select an address returned by the platform Bonjour resolver. Apply the
/// same loopback opt-in and self-port exclusion as the broadcast fallback.
pub fn service_address<S: std::hash::BuildHasher>(
    addresses: &[String],
    port: u16,
    local_ips: &HashSet<IpAddr, S>,
) -> Option<IpAddr> {
    let allow_local = allow_localhost_discovery();
    let self_port = self_port_from_env();
    let eligible: Vec<IpAddr> = addresses
        .iter()
        .filter_map(|address| address.parse::<IpAddr>().ok())
        .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
        .filter(|ip| {
            if allow_local {
                !is_self_host(*ip, port, local_ips, self_port)
            } else {
                !ip.is_loopback() && !local_ips.contains(ip)
            }
        })
        .collect();
    pick_primary_ip(&eligible)
}

#[cfg(feature = "mdns")]
/// Browses `_oyna._tcp`, the service OynaStream hosts advertise, and sends UDP broadcast probes.
pub fn scan_oyna_hosts(timeout_ms: u64) -> Vec<OynaHost> {
    let local_ips = get_local_ip_set();
    let allow_localhost = allow_localhost_discovery();
    let self_port = self_port_from_env();
    let mut hosts: Vec<OynaHost> = Vec::new();

    let broadcast_local_ips = local_ips.clone();
    let broadcast_handle = std::thread::Builder::new()
        .name("oyna-broadcast-probe".into())
        .spawn(move || probe_broadcast(Duration::from_millis(timeout_ms), &broadcast_local_ips));

    // A failure here (no Local Network permission, no multicast interface)
    // used to vanish, leaving an empty list and no clue why.
    match ServiceDaemon::new() {
        Err(error) => tracing::warn!(?error, "mdns: could not start the browser"),
        Ok(mdns) => match mdns.browse(OYNA_MDNS_SERVICE) {
            Err(error) => {
                tracing::warn!(?error, "mdns: could not browse for oyna hosts");
                shutdown_mdns(&mdns);
            }
            Ok(receiver) => {
                let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                while Instant::now() < deadline {
                    if let Ok(ServiceEvent::ServiceResolved(info)) =
                        receiver.recv_timeout(Duration::from_millis(80))
                    {
                        let remote_addrs: Vec<IpAddr> = info
                            .get_addresses()
                            .iter()
                            .map(mdns_sd::ScopedIp::to_ip_addr)
                            .filter(|ip| allow_localhost || !local_ips.contains(ip))
                            .collect();
                        let Some(ip) = pick_primary_ip(&remote_addrs) else {
                            continue;
                        };
                        let port = info.get_port();
                        if allow_localhost && is_self_host(ip, port, &local_ips, self_port) {
                            continue;
                        }
                        let ip = ip.to_string();
                        if hosts.iter().any(|host| host.ip == ip && host.port == port) {
                            continue;
                        }

                        // Plan 14 A: `rid` is the only identity an advertisement carries.
                        // The label is derived from it, so a stranger and the host agree
                        // on the code without a second TXT key.
                        let rid = info.get_property_val_str("rid").and_then(rid_from_hex);
                        let advertised_name = info
                            .get_property_val_str("name")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let instance = instance_name_unescaped(info.get_fullname());
                        let name = advertised_name.unwrap_or_else(|| {
                            if instance.is_empty() {
                                scanned_name(rid.as_ref(), "Oyna")
                            } else {
                                instance
                            }
                        });
                        // An old host may still advertise `security`; a plan 14 host does
                        // not, and the scan must not pretend to know. The handshake decides.
                        let security = info
                            .get_property_val_str("security")
                            .unwrap_or("unknown")
                            .to_string();
                        let role = info
                            .get_property_val_str("role")
                            .filter(|role| !role.is_empty())
                            .unwrap_or("host")
                            .to_string();
                        let state = info
                            .get_property_val_str("state")
                            .filter(|state| !state.is_empty())
                            .map(str::to_string);

                        hosts.push(OynaHost {
                            name,
                            ip,
                            port,
                            // Codecs and features are learned after the handshake; the
                            // advertisement no longer carries them.
                            codecs: Vec::new(),
                            paired: security == "pinned-tls13",
                            security,
                            role,
                            features: Vec::new(),
                            rid: rid.map(|rid| oyna_core::rid_hex(&rid)),
                            state,
                            device_id: None,
                            drop: None,
                        });
                    }
                }
                shutdown_mdns(&mdns);
            }
        },
    }

    if let Ok(handle) = broadcast_handle
        && let Ok(broadcast_hosts) = handle.join()
    {
        for b_host in broadcast_hosts {
            if !hosts.iter().any(|h| {
                (h.ip == b_host.ip && h.port == b_host.port)
                    || (h.rid.is_some() && h.rid == b_host.rid)
            }) {
                hosts.push(b_host);
            }
        }
    }

    // Some APs deliver multicast in one direction only (or block wired-to-
    // wireless mDNS). A short TCP sweep for the default OynaStream port
    // gives the viewer a fallback that does not depend on multicast.
    hosts.extend(probe_oyna_ports(
        &local_ips,
        &hosts,
        allow_localhost,
        self_port,
    ));
    hosts.sort_by(|a, b| a.ip.cmp(&b.ip));
    hosts
}

#[cfg(feature = "mdns")]
fn probe_oyna_ports(
    local_ips: &HashSet<IpAddr>,
    existing: &[OynaHost],
    allow_localhost: bool,
    self_port: Option<u16>,
) -> Vec<OynaHost> {
    let mut candidate_ips: Vec<String> = if let Some(prefix) = detect_local_ipv4_prefix() {
        (1..=254u8)
            .map(|host_byte| format!("{prefix}.{host_byte}"))
            .collect()
    } else {
        Vec::new()
    };
    if allow_localhost && !candidate_ips.iter().any(|ip| ip == "127.0.0.1") {
        candidate_ips.push("127.0.0.1".to_owned());
    }
    if candidate_ips.is_empty() {
        return Vec::new();
    }

    let local_ips = Arc::new(local_ips.clone());
    let seen: Arc<HashSet<(String, u16)>> = Arc::new(
        existing
            .iter()
            .map(|host| (host.ip.clone(), host.port))
            .collect(),
    );
    let ips = Arc::new(candidate_ips);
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
                    if (!allow_localhost && local_ips.contains(&parsed))
                        || (allow_localhost
                            && is_self_host(
                                parsed,
                                oyna_policy::DEFAULT_PORT,
                                &local_ips,
                                self_port,
                            ))
                        || seen.contains(&(ip.clone(), oyna_policy::DEFAULT_PORT))
                    {
                        continue;
                    }
                    let Ok(addr) =
                        format!("{ip}:{}", oyna_policy::DEFAULT_PORT).parse::<SocketAddr>()
                    else {
                        continue;
                    };
                    if StdTcpStream::connect_timeout(&addr, Duration::from_millis(220)).is_ok()
                        && let Ok(mut guard) = found.lock()
                        && !guard
                            .iter()
                            .any(|h| h.ip == *ip && h.port == oyna_policy::DEFAULT_PORT)
                    {
                        guard.push(OynaHost {
                            name: format!("Oyna ({ip})"),
                            ip: ip.clone(),
                            port: oyna_policy::DEFAULT_PORT,
                            codecs: Vec::new(),
                            // An open TCP port does not reveal whether TLS/PIN
                            // pairing is required. Only mDNS can establish that.
                            security: "unknown".to_string(),
                            role: "unknown".to_string(),
                            paired: false,
                            features: Vec::new(),
                            rid: None,
                            state: None,
                            device_id: None,
                            drop: None,
                        });
                    }
                }
            });
        }
    });

    let mut hosts = found.lock().map_or_default(|guard| guard.clone());
    hosts.sort_by(|a, b| a.ip.cmp(&b.ip));
    hosts
}

#[cfg(feature = "mdns")]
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

    #[test]
    fn a_scanned_host_with_a_rid_gets_a_neutral_name() {
        let rid = [0xaa, 0xc3, 0xf0, 0, 0, 0, 0, 0];
        // The instance name is ignored when the rid is present: a stranger
        // cannot know the platform, so the label is "Computer", not "Mac".
        assert_eq!(
            scanned_name(Some(&rid), "jordans-mac-mini"),
            "Computer \u{b7} NB1Z"
        );
        // An old host has no rid; its instance name is all there is.
        assert_eq!(scanned_name(None, "jordans-mac-mini"), "jordans-mac-mini");
    }

    #[test]
    fn a_trusted_rid_turns_a_neutral_scan_into_the_real_name() {
        use std::time::{Duration, UNIX_EPOCH};

        let key = oyna_core::AdvertisingKey::from_bytes([9u8; oyna_core::ADVERTISING_KEY_LEN]);
        let now = UNIX_EPOCH + Duration::from_hours(20_000 * 24);
        let rid = key.today(now).bytes;
        let device = oyna_core::TrustedDevice {
            public_key: [7u8; oyna_core::PUBLIC_KEY_LEN],
            name: "Mac mini".to_owned(),
            platform: oyna_core::Platform::MacOs,
            kind: oyna_core::DeviceKind::Personal,
            permissions: oyna_core::Permissions::ALL_PERSONAL,
            added_at: 0,
            introduced_by: None,
            wake: None,
            adv_key: Some(*key.as_bytes()),
            ask_each_time: false,
            last_seen: 0,
            nickname: None,
            feature_switches: oyna_core::FeatureSwitches::NONE,
        };
        let neutral = OynaHost {
            name: neutral_label("Computer", &rid),
            ip: "192.0.2.10".to_owned(),
            port: 5901,
            codecs: Vec::new(),
            security: "unknown".to_owned(),
            role: "host".to_owned(),
            paired: false,
            features: Vec::new(),
            rid: Some(oyna_core::rid_hex(&rid)),
            state: Some("ready".to_owned()),
            device_id: None,
            drop: None,
        };

        // A viewer that does not trust the host keeps the neutral label.
        let mut hosts = vec![neutral.clone()];
        assert!(!resolve_trusted_hosts(&mut hosts, &[], now));
        assert_eq!(hosts[0].name, neutral.name);
        assert!(hosts[0].device_id.is_none());

        // A viewer holding the host's advertising key shows the real name and
        // the device id the emblem is drawn from.
        assert!(resolve_trusted_hosts(
            &mut hosts,
            std::slice::from_ref(&device),
            now
        ));
        assert_eq!(hosts[0].name, "Mac mini");
        assert_eq!(
            hosts[0].device_id.as_deref(),
            Some(device.device_id().to_string().as_str())
        );
        assert!(hosts[0].paired);

        let own = oyna_core::AdvertisingKey::from_bytes([3; 32]);
        let mut stranger = neutral.clone();
        stranger.rid = Some(oyna_core::rid_hex(&[5; 8]));
        hosts.push(stranger);
        for id in own.expected_rids(now) {
            hosts.push(OynaHost {
                rid: Some(oyna_core::rid_hex(&id.bytes)),
                ..neutral.clone()
            });
        }
        remove_own_hosts(&mut hosts, &own, now);
        assert_eq!(hosts.len(), if allow_localhost_discovery() { 4 } else { 2 });
        assert!(hosts[0].paired);
        assert!(!hosts[1].paired);
        assert_eq!(hosts[1].name, neutral.name);
    }

    #[test]
    fn the_rid_hex_parses_the_way_the_advertiser_writes_it() {
        let rid = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x7f];
        assert_eq!(oyna_core::rid_hex(&rid), "001122334455667f");
        assert_eq!(rid_from_hex("001122334455667f"), Some(rid));
        assert_eq!(rid_from_hex("nope"), None);
    }
}
