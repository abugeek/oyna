//! UDP broadcast discovery probe and responder (Phase 2 D6).
//!
//! Many school and office networks drop multicast DNS (mDNS) traffic across
//! Wi-Fi access points or subnets. This module implements a lightweight,
//! privacy-preserving UDP broadcast discovery probe on fixed port 5909:
//! - Viewers and casters broadcast a short query: `OYNA_PROBE_V1`.
//! - Hosts answer with the exact same rotating anonymous `rid`
//!   they publish in mDNS: `OYNA_RESP_V1:{"rid":"...","role":"host","state":"ready","port":5901,"ver":"1"}`.
//! - Strangers on the network learn nothing new beyond what mDNS already carries.
//! - Trusted devices resolve the `rid` using their stored advertising keys.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use oyna_core::rid_from_hex;
use serde::{Deserialize, Serialize};

use crate::{OynaHost, scanned_name};

/// Fixed discovery port for OynaStream UDP broadcast probes (Phase 2 D6).
pub const OYNA_DISCOVERY_PORT: u16 = 5909;

/// Fixed query magic sent in a broadcast probe.
pub const PROBE_MAGIC: &[u8] = b"OYNA_PROBE_V1";

/// Response prefix indicating a valid OynaStream probe response.
pub const PROBE_RESPONSE_PREFIX: &[u8] = b"OYNA_RESP_V1:";

/// Information advertised in a broadcast probe response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbePayload {
    /// Human-readable device name advertised on the local network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 16-hex-character rotating anonymous ID (plan 14 A), matching mDNS TXT `rid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    /// Role string, e.g. "host", "loginwindow".
    pub role: String,
    /// Host state string, e.g. "ready", "busy".
    pub state: String,
    /// TCP control port for connecting to this host.
    pub port: u16,
    /// Set when this device takes Drops on `port`: `true` while it is open to
    /// everyone nearby. Absent from an older Oyna, which is never a target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop: Option<bool>,
    /// Protocol version range, currently "1".
    #[serde(default = "default_version")]
    pub ver: String,
}

fn default_version() -> String {
    "1".to_string()
}

impl ProbePayload {
    /// Encodes this payload into wire bytes: `OYNA_RESP_V1:<json>`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = PROBE_RESPONSE_PREFIX.to_vec();
        if let Ok(json) = serde_json::to_vec(self) {
            bytes.extend_from_slice(&json);
        }
        bytes
    }

    /// Decodes a response datagram into `ProbePayload`.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !bytes.starts_with(PROBE_RESPONSE_PREFIX) {
            return None;
        }
        let json_slice = &bytes[PROBE_RESPONSE_PREFIX.len()..];
        serde_json::from_slice(json_slice).ok()
    }
}

/// Host parameters to advertise via broadcast.
#[derive(Debug, Clone)]
pub struct BroadcastAdvertisement {
    /// Bound control TCP port.
    pub port: u16,
    /// Human-readable device name advertised on the local network.
    pub name: Option<String>,
    /// Today's rotating rid as 16 hex characters.
    pub rid: Option<String>,
    /// Role ("host", "loginwindow").
    pub role: String,
    /// State ("ready", "busy").
    pub state: String,
    /// See [`ProbePayload::drop`].
    pub drop: Option<bool>,
}

/// Background responder that listens for `OYNA_PROBE_V1` and replies.
pub struct BroadcastResponder {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for BroadcastResponder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BroadcastResponder")
            .field("running", &!self.stop.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl BroadcastResponder {
    /// Starts a broadcast responder on `0.0.0.0:bind_port`.
    /// When `bind_port` is 0, it defaults to `OYNA_DISCOVERY_PORT` (5909).
    pub fn start(
        bind_port: u16,
        advertisement: BroadcastAdvertisement,
    ) -> Result<Self, std::io::Error> {
        let port = if bind_port == 0 {
            OYNA_DISCOVERY_PORT
        } else {
            bind_port
        };
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_read_timeout(Some(Duration::from_millis(300)))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);

        let handle = std::thread::Builder::new()
            .name("oyna-broadcast-responder".into())
            .spawn(move || {
                let mut buf = [0u8; 512];
                while !stop_clone.load(Ordering::Relaxed) {
                    match socket.recv_from(&mut buf) {
                        Ok((len, peer)) => {
                            if len == PROBE_MAGIC.len() && &buf[..len] == PROBE_MAGIC {
                                let payload = ProbePayload {
                                    name: advertisement.name.clone(),
                                    rid: advertisement.rid.clone(),
                                    role: advertisement.role.clone(),
                                    state: advertisement.state.clone(),
                                    port: advertisement.port,
                                    drop: advertisement.drop,
                                    ver: "1".to_string(),
                                };
                                let response = payload.encode();
                                if let Err(e) = socket.send_to(&response, peer) {
                                    tracing::debug!(
                                        ?e,
                                        ?peer,
                                        "failed to send broadcast probe response"
                                    );
                                }
                            }
                        }
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(e) => {
                            tracing::debug!(?e, "broadcast responder recv error");
                        }
                    }
                }
            })?;

        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for BroadcastResponder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Collects all IPv4 broadcast destinations for this machine.
fn collect_broadcast_destinations(target_port: u16) -> Vec<SocketAddr> {
    let mut addrs = Vec::new();
    // Universal broadcast
    addrs.push(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::BROADCAST),
        target_port,
    ));

    // Per-interface subnet broadcasts
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            if let if_addrs::IfAddr::V4(ref v4) = iface.addr {
                if v4.ip.is_loopback() {
                    continue;
                }
                if let Some(bcast) = v4.broadcast {
                    let dest = SocketAddr::new(IpAddr::V4(bcast), target_port);
                    if !addrs.contains(&dest) {
                        addrs.push(dest);
                    }
                } else {
                    // Compute broadcast as (ip | !netmask)
                    let ip_u32 = u32::from(v4.ip);
                    let mask_u32 = u32::from(v4.netmask);
                    let bcast_u32 = ip_u32 | (!mask_u32);
                    let dest = SocketAddr::new(IpAddr::V4(Ipv4Addr::from(bcast_u32)), target_port);
                    if !addrs.contains(&dest) {
                        addrs.push(dest);
                    }
                }
            }
        }
    }

    addrs
}

/// Performs a UDP broadcast probe to discover OynaStream hosts.
pub fn probe_broadcast<S: std::hash::BuildHasher>(
    timeout: Duration,
    local_ips: &HashSet<IpAddr, S>,
) -> Vec<OynaHost> {
    probe_broadcast_on_port(timeout, local_ips, OYNA_DISCOVERY_PORT)
}

/// Performs a UDP broadcast probe on a specific destination port.
pub fn probe_broadcast_on_port<S: std::hash::BuildHasher>(
    timeout: Duration,
    local_ips: &HashSet<IpAddr, S>,
    target_port: u16,
) -> Vec<OynaHost> {
    probe_broadcast_with_options(
        timeout,
        local_ips,
        target_port,
        crate::allow_localhost_discovery(),
        crate::self_port_from_env(),
    )
}

pub(crate) fn probe_broadcast_with_options<S: std::hash::BuildHasher>(
    timeout: Duration,
    local_ips: &HashSet<IpAddr, S>,
    target_port: u16,
    allow_localhost: bool,
    self_port: Option<u16>,
) -> Vec<OynaHost> {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return Vec::new();
    };
    if let Err(e) = socket.set_broadcast(true) {
        tracing::debug!(?e, "failed to enable socket broadcast");
    }

    let mut destinations = Vec::new();
    if allow_localhost {
        destinations.push(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            target_port,
        ));
        if target_port != 5902 {
            destinations.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5902));
        }
    }
    for dest in collect_broadcast_destinations(target_port) {
        if !destinations.contains(&dest) {
            destinations.push(dest);
        }
    }
    for dest in &destinations {
        if let Err(e) = socket.send_to(PROBE_MAGIC, dest) {
            tracing::debug!(?e, %dest, "failed to send broadcast probe");
        }
    }

    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    let mut buf = [0u8; 1024];

    // Sleep until a reply or the deadline instead of waking every 50 ms.
    // Bound retained responses even on a noisy network.
    while found.len() < 256 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Err(error) = socket.set_read_timeout(Some(remaining)) {
            tracing::debug!(?error, "failed to set read timeout on probe socket");
            break;
        }
        match socket.recv_from(&mut buf) {
            Ok((len, peer)) => {
                let peer_is_local = peer.ip().is_loopback() || local_ips.contains(&peer.ip());
                if !allow_localhost && peer_is_local {
                    continue;
                }
                let Some(payload) = ProbePayload::decode(&buf[..len]) else {
                    continue;
                };
                if allow_localhost
                    && crate::is_self_host(peer.ip(), payload.port, local_ips, self_port)
                {
                    continue;
                }

                let ip_str = peer.ip().to_string();
                if found.iter().any(|h: &OynaHost| {
                    (h.ip == ip_str && h.port == payload.port)
                        || (payload.rid.is_some() && h.rid == payload.rid)
                        || (peer_is_local
                            && h.port == payload.port
                            && h.ip
                                .parse::<IpAddr>()
                                .is_ok_and(|ip| ip.is_loopback() || local_ips.contains(&ip)))
                }) {
                    continue;
                }

                let rid_bytes = payload.rid.as_deref().and_then(rid_from_hex);
                let name = payload
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(
                        || scanned_name(rid_bytes.as_ref(), &format!("Oyna ({ip_str})")),
                        str::to_owned,
                    );

                found.push(OynaHost {
                    name,
                    ip: ip_str,
                    port: payload.port,
                    codecs: Vec::new(),
                    security: "unknown".to_string(),
                    role: payload.role,
                    paired: false,
                    features: Vec::new(),
                    rid: payload.rid,
                    state: Some(payload.state),
                    device_id: None,
                    drop: payload.drop,
                });
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(e) => {
                tracing::debug!(?e, "probe recv error");
                break;
            }
        }
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trips_through_wire_format() {
        let payload = ProbePayload {
            name: None,
            rid: Some("0123456789abcdef".to_string()),
            role: "host".to_string(),
            state: "ready".to_string(),
            drop: None,
            port: 5901,
            ver: "1".to_string(),
        };
        let encoded = payload.encode();
        assert!(encoded.starts_with(PROBE_RESPONSE_PREFIX));

        let decoded = ProbePayload::decode(&encoded).expect("valid decode");
        assert_eq!(decoded, payload);
    }

    #[test]
    fn payload_decode_rejects_missing_or_bad_prefix() {
        assert!(ProbePayload::decode(b"INVALID_PREFIX:{}").is_none());
        assert!(ProbePayload::decode(b"").is_none());
        assert!(ProbePayload::decode(b"OYNA_RESP_V1:not-json").is_none());
    }

    #[test]
    fn broadcast_responder_replies_to_probe() {
        let test_socket = UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral socket");
        let port = test_socket.local_addr().expect("addr").port();
        drop(test_socket);

        let adv = BroadcastAdvertisement {
            port: 5901,
            name: Some("Test PC".to_string()),
            rid: Some("deadbeefcafebabe".to_string()),
            role: "host".to_string(),
            state: "ready".to_string(),
            drop: Some(true),
        };

        let responder = BroadcastResponder::start(port, adv).expect("start responder");

        let client = UdpSocket::bind("127.0.0.1:0").expect("bind client socket");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        client
            .send_to(PROBE_MAGIC, ("127.0.0.1", port))
            .expect("send probe");

        let mut buf = [0u8; 512];
        let (len, _src) = client.recv_from(&mut buf).expect("recv reply");
        let reply = ProbePayload::decode(&buf[..len]).expect("valid reply");

        assert_eq!(reply.port, 5901);
        assert_eq!(reply.role, "host");
        assert_eq!(reply.state, "ready");
        assert_eq!(reply.rid.as_deref(), Some("deadbeefcafebabe"));
        assert_eq!(reply.drop, Some(true));
        // An older Oyna says nothing about Drop, so it is never a target.
        let old = br#"OYNA_RESP_V1:{"role":"host","state":"ready","port":5901,"ver":"1"}"#;
        assert_eq!(ProbePayload::decode(old).expect("old reply").drop, None);

        drop(responder);
    }

    #[test]
    fn localhost_discovery_probes_loopback_and_filters_only_self_port() {
        let test_socket = UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral socket");
        let responder_port = test_socket.local_addr().expect("addr").port();
        drop(test_socket);

        let adv = BroadcastAdvertisement {
            port: 5911,
            name: None,
            rid: Some("0123456789abcdef".to_string()),
            role: "host".to_string(),
            state: "ready".to_string(),
            drop: None,
        };
        let responder = BroadcastResponder::start(responder_port, adv).expect("start responder");
        let local_ips = crate::get_local_ip_set();

        // Disabled: local loopback responder is filtered out.
        let disabled = probe_broadcast_with_options(
            Duration::from_millis(150),
            &local_ips,
            responder_port,
            false,
            None,
        );
        assert!(disabled.is_empty());

        // Enabled with different OYNA_SELF_PORT: peer instance on 5911 is discovered.
        let discovered = probe_broadcast_with_options(
            Duration::from_millis(200),
            &local_ips,
            responder_port,
            true,
            Some(5901),
        );
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].port, 5911);

        // Enabled with matching OYNA_SELF_PORT: self instance on 5911 is filtered out.
        let filtered_self = probe_broadcast_with_options(
            Duration::from_millis(150),
            &local_ips,
            responder_port,
            true,
            Some(5911),
        );
        assert!(filtered_self.is_empty());

        drop(responder);
    }
}
