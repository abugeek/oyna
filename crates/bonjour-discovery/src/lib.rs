//! Dual-Mode Mac Mini Discovery Engine (Bonjour mDNS + Fast /24 Port 5900 Banner Prober).

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

pub const RFB_MDNS_SERVICE: &str = "_rfb._tcp.local.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredMac {
    pub instance_name: String,
    pub hostname: String,
    pub ip: String,
    pub port: u16,
    pub rtt_ms: Option<f64>,
    pub is_apple_screen_sharing: bool,
}

pub async fn scan_mac_minis(timeout_ms: u64) -> Vec<DiscoveredMac> {
    let mut by_ip: HashMap<String, DiscoveredMac> = HashMap::new();

    if let Ok(mdns) = ServiceDaemon::new() {
        if let Ok(receiver) = mdns.browse(RFB_MDNS_SERVICE) {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            while Instant::now() < deadline {
                if let Ok(event) = receiver.recv_timeout(Duration::from_millis(60)) {
                    if let ServiceEvent::ServiceResolved(info) = event {
                        if let Some(ip) = info.get_addresses().iter().next() {
                            let ip_str = ip.to_string();
                            let port = info.get_port();
                            let (rtt_ms, is_apple) = probe_rfb_banner(&ip_str, port).await;
                            by_ip.insert(
                                ip_str.clone(),
                                DiscoveredMac {
                                    instance_name: info.get_fullname().to_string(),
                                    hostname: info.get_hostname().trim_end_matches('.').to_string(),
                                    ip: ip_str,
                                    port,
                                    rtt_ms,
                                    is_apple_screen_sharing: is_apple,
                                },
                            );
                        }
                    }
                }
            }
        }
        let _ = mdns.shutdown();
    }

    if let Some(prefix) = detect_local_ipv4_prefix() {
        let mut tasks = Vec::with_capacity(254);
        for host_byte in 1..=254u8 {
            let ip = format!("{}.{}", prefix, host_byte);
            if by_ip.contains_key(&ip) {
                continue;
            }
            tasks.push(tokio::spawn(async move {
                let (rtt, is_apple) = probe_rfb_banner(&ip, 5900).await;
                rtt.map(|ms| DiscoveredMac {
                    instance_name: if is_apple {
                        format!("macOS Screen Sharing ({})", ip)
                    } else {
                        format!("RFB Server ({})", ip)
                    },
                    hostname: ip.clone(),
                    ip,
                    port: 5900,
                    rtt_ms: Some(ms),
                    is_apple_screen_sharing: is_apple,
                })
            }));
        }
        for t in tasks {
            if let Ok(Some(mac)) = t.await {
                by_ip.insert(mac.ip.clone(), mac);
            }
        }
    }

    let mut list: Vec<DiscoveredMac> = by_ip.into_values().collect();
    list.sort_by(|a, b| a.ip.cmp(&b.ip));
    list
}

pub async fn probe_rfb_banner(ip: &str, port: u16) -> (Option<f64>, bool) {
    let Ok(addr) = format!("{}:{}", ip, port).parse::<SocketAddr>() else {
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
