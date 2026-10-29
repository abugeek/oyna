//! mDNS Host Advertiser
//!
//! Announces this machine on the local network as an OrchardPane Host
//! (`_orchardpane._tcp.local.`) with metadata TXT records.

use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::collections::HashMap;

/// Manages active mDNS advertisement of this machine's host server.
pub struct HostAdvertiser {
    daemon: ServiceDaemon,
    registered_fullnames: Vec<String>,
}

impl std::fmt::Debug for HostAdvertiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostAdvertiser")
            .field("registered_fullnames", &self.registered_fullnames)
            .finish_non_exhaustive()
    }
}

impl HostAdvertiser {
    /// Advertise an OrchardStream host (OPV1/OPV2 over TCP/UDP).
    pub fn register_orchard(
        instance_name: &str,
        port: u16,
        host_uuid: &str,
        os_kind: &str,
        codecs: &str,
        fps: u32,
        paired: bool,
    ) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let host_name = format!("{}.local.", sanitize_host_label(instance_name));

        let mut props = HashMap::new();
        props.insert("name".to_string(), instance_name.to_string());
        props.insert("uuid".to_string(), host_uuid.to_string());
        props.insert("os".to_string(), os_kind.to_string());
        props.insert("ver".to_string(), "1.0".to_string());
        props.insert("codec".to_string(), codecs.to_string());
        props.insert("fps".to_string(), fps.to_string());
        props.insert("path".to_string(), "orchardstream".to_string());
        props.insert(
            "security".to_string(),
            if paired { "pinned-tls13" } else { "legacy" }.to_string(),
        );
        props.insert(
            "features".to_string(),
            "audio,clipboard,displays".to_string(),
        );
        // Paired sessions keep media on TLS/TCP; legacy sessions may use OPV2.
        props.insert(
            "transport".to_string(),
            if paired { "tcp" } else { "udp" }.to_string(),
        );

        let service = ServiceInfo::new(
            "_orchardpane._tcp.local.",
            instance_name,
            &host_name,
            "",
            port,
            Some(props),
        )
        .map_err(|e| e.to_string())?;
        let fullname = service.get_fullname().to_string();
        daemon.register(service).map_err(|e| e.to_string())?;

        Ok(Self {
            daemon,
            registered_fullnames: vec![fullname],
        })
    }

    /// Unregisters all advertised services.
    pub fn unregister(&mut self) {
        for fullname in &self.registered_fullnames {
            if let Err(error) = self.daemon.unregister(fullname) {
                tracing::debug!(?error, "daemon.unregister failed");
            }
        }
        self.registered_fullnames.clear();
    }
}

impl Drop for HostAdvertiser {
    fn drop(&mut self) {
        self.unregister();
    }
}

fn sanitize_host_label(name: &str) -> String {
    let mut label: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while label.contains("--") {
        label = label.replace("--", "-");
    }
    let label = label.trim_matches('-').to_string();
    if label.is_empty() {
        "orchardpane-host".to_string()
    } else {
        label
    }
}
