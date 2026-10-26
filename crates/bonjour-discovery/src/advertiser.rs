//! mDNS Host Advertiser
//!
//! Announces this machine on the local network as both a standard RFB VNC server (`_rfb._tcp.local.`)
//! and an OrchardPane Host (`_orchardpane._tcp.local.`) with metadata TXT records.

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
    /// Advertise an OrchardStream-only host without claiming to be an RFB/VNC
    /// server. The Windows DXGI + NVENC host speaks OPV1/OPV2, not RFB.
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

    /// Registers this host on the LAN via mDNS.
    pub fn register(
        instance_name: &str,
        port: u16,
        host_uuid: &str,
        os_kind: &str,
    ) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let mut registered_fullnames = Vec::new();

        let host_name = format!("{}.local.", instance_name.to_lowercase().replace(' ', "-"));

        // 1. Advertise _rfb._tcp.local. for native Screen Sharing and VNC clients
        let mut rfb_props = HashMap::new();
        rfb_props.insert("name".to_string(), instance_name.to_string());
        rfb_props.insert("uuid".to_string(), host_uuid.to_string());

        let rfb_service = ServiceInfo::new(
            "_rfb._tcp.local.",
            instance_name,
            &host_name,
            "",
            port,
            Some(rfb_props),
        )
        .map_err(|e| e.to_string())?;

        let rfb_fullname = rfb_service.get_fullname().to_string();
        daemon.register(rfb_service).map_err(|e| e.to_string())?;
        registered_fullnames.push(rfb_fullname);

        // 2. Advertise _orchardpane._tcp.local. for OrchardPane peers
        let mut op_props = HashMap::new();
        op_props.insert("name".to_string(), instance_name.to_string());
        op_props.insert("uuid".to_string(), host_uuid.to_string());
        op_props.insert("os".to_string(), os_kind.to_string());
        op_props.insert("ver".to_string(), "1.0".to_string());

        let op_service = ServiceInfo::new(
            "_orchardpane._tcp.local.",
            instance_name,
            &host_name,
            "",
            port,
            Some(op_props),
        )
        .map_err(|e| e.to_string())?;

        let op_fullname = op_service.get_fullname().to_string();
        daemon.register(op_service).map_err(|e| e.to_string())?;
        registered_fullnames.push(op_fullname);

        Ok(Self {
            daemon,
            registered_fullnames,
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
