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
            let _ = self.daemon.unregister(fullname);
        }
        self.registered_fullnames.clear();
    }
}

impl Drop for HostAdvertiser {
    fn drop(&mut self) {
        self.unregister();
    }
}
