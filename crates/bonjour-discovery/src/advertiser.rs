//! mDNS host advertiser (plan 14 section A).
//!
//! A stranger on the network sees only what an advertisement cannot avoid
//! saying: the service type, the port, the compartment's address, a neutral
//! instance name ("Mac · 7F2K"), and four TXT keys:
//!
//! | Key | Meaning |
//! |---|---|
//! | `rid` | today's resolvable id, 16 lowercase hex characters |
//! | `role` | `host` or `loginwindow` |
//! | `state` | `ready` or `busy` |
//! | `ver` | protocol version range, currently `1` |
//!
//! The name, the permanent uuid, the OS tag, the codecs, the frame rate, the
//! transport, the security mode and the capability list are gone: a viewer
//! learns all of those after the handshake. `rid` rotates at midnight UTC and
//! is unrelated to any other day's value, so a stranger cannot link this
//! machine across days.
//!
//! This API has no parameter for a personal name on purpose: callers cannot
//! advertise one by mistake.

use std::collections::HashMap;

use mdns_sd::{ServiceDaemon, ServiceInfo};
use oyna_core::{neutral_label, rid_hex};

/// Protocol version range advertised in TXT `ver`.
pub const TXT_VERSION: &str = "1";

/// What a host publishes.
#[derive(Debug, Clone, Copy)]
pub struct Advertisement<'a> {
    /// Bound control port.
    pub port: u16,
    /// Human-readable device name advertised on the local network.
    pub name: Option<&'a str>,
    /// The platform word fallback: "Mac", "Windows", "Linux".
    pub platform_word: &'a str,
    /// Today's rid from [`oyna_core::AdvertisingKey`], if the host has its
    /// advertising key.
    pub rid: Option<&'a [u8; oyna_core::RID_LEN]>,
    /// `host` for the user-session host, `loginwindow` for the plan 02 helper.
    pub role: &'a str,
    /// `ready` today; `busy` when the host stops taking viewers.
    pub state: &'a str,
    /// Whether this host takes Drops on `port`, and from everyone nearby. Only
    /// the broadcast fallback says it; Bonjour has [`crate::drop`].
    pub drop: Option<bool>,
}

impl Advertisement<'_> {
    /// The advertised instance name: the device's real name when set, or a
    /// neutral platform label as fallback.
    #[must_use]
    pub fn label(&self) -> String {
        if let Some(name) = self.name.map(str::trim).filter(|s| !s.is_empty()) {
            return name.to_owned();
        }
        match self.rid {
            Some(rid) => neutral_label(self.platform_word, rid),
            None => self.platform_word.to_owned(),
        }
    }
}

/// Manages active mDNS advertisement of this machine's host server.
pub struct HostAdvertiser {
    daemon: ServiceDaemon,
    registered_fullnames: Vec<String>,
    broadcast_responder: Option<crate::broadcast::BroadcastResponder>,
}

impl std::fmt::Debug for HostAdvertiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostAdvertiser")
            .field("registered_fullnames", &self.registered_fullnames)
            .field("broadcast_responder", &self.broadcast_responder)
            .finish_non_exhaustive()
    }
}

impl HostAdvertiser {
    /// Advertise an OynaStream host (OYN1/OYN2 over TCP/UDP) anonymously.
    pub fn register(advertisement: &Advertisement<'_>) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let label = advertisement.label();

        let mut props = HashMap::new();
        if let Some(name) = advertisement.name.map(str::trim).filter(|s| !s.is_empty()) {
            props.insert("name".to_string(), name.to_string());
        }
        if let Some(rid) = advertisement.rid {
            props.insert("rid".to_string(), rid_hex(rid));
        }
        props.insert("role".to_string(), advertisement.role.to_string());
        props.insert("state".to_string(), advertisement.state.to_string());
        props.insert("ver".to_string(), TXT_VERSION.to_string());

        let fullname = register_service(
            &daemon,
            crate::OYNA_MDNS_SERVICE,
            &label,
            advertisement.port,
            props,
        )?;

        let broadcast_responder = crate::broadcast::BroadcastResponder::start(
            crate::broadcast::OYNA_DISCOVERY_PORT,
            crate::broadcast::BroadcastAdvertisement {
                port: advertisement.port,
                name: advertisement
                    .name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                rid: advertisement.rid.map(rid_hex),
                role: advertisement.role.to_string(),
                state: advertisement.state.to_string(),
                drop: advertisement.drop,
            },
        )
        .map_err(|e| {
            tracing::debug!(
                ?e,
                "could not start UDP broadcast responder on 5909; continuing with mDNS"
            );
            e
        })
        .ok();

        Ok(Self {
            daemon,
            registered_fullnames: vec![fullname],
            broadcast_responder,
        })
    }

    /// Unregisters all advertised services.
    pub fn unregister(&mut self) {
        self.broadcast_responder.take();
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

/// Registers one service on this machine and returns its full name.
pub(crate) fn register_service(
    daemon: &ServiceDaemon,
    service_type: &str,
    label: &str,
    port: u16,
    txt: HashMap<String, String>,
) -> Result<String, String> {
    let host_name = format!("{}.local.", sanitize_host_label(label));
    let service = ServiceInfo::new(service_type, label, &host_name, "", port, Some(txt))
        .map_err(|e| e.to_string())?
        // The address is left empty above, so the daemon must fill it in from the
        // machine's interfaces. Without this, the service is registered with no
        // address at all: the daemon answers every `_oyna._tcp` query with "No
        // addrs on LAN", and a phone never sees the PC (found on the Mac to
        // Windows to Android rig, 2026-11-09; the Mac only found the PC by its
        // address probe).
        .enable_addr_auto();
    let fullname = service.get_fullname().to_string();
    daemon.register(service).map_err(|e| e.to_string())?;
    Ok(fullname)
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
        "oyna-host".to_string()
    } else {
        label
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_label_is_neutral_and_rotates_with_the_rid() {
        let rid = [0xaa, 0xc3, 0xf0, 0, 0, 0, 0, 0];
        let advertisement = Advertisement {
            port: 5901,
            name: None,
            platform_word: "Mac",
            rid: Some(&rid),
            role: "host",
            state: "ready",
            drop: None,
        };
        assert_eq!(advertisement.label(), "Mac \u{b7} NB1Z");
        assert!(!advertisement.label().contains("mac-mini"));
    }

    #[test]
    fn with_a_name_the_label_is_the_device_name() {
        let rid = [0xaa, 0xc3, 0xf0, 0, 0, 0, 0, 0];
        let advertisement = Advertisement {
            port: 5901,
            name: Some("Abdilox Windows"),
            platform_word: "Windows",
            rid: Some(&rid),
            role: "host",
            state: "ready",
            drop: None,
        };
        assert_eq!(advertisement.label(), "Abdilox Windows");
    }

    #[test]
    fn without_a_rid_the_label_is_only_the_platform_word() {
        let advertisement = Advertisement {
            port: 5901,
            name: None,
            platform_word: "Windows",
            rid: None,
            role: "host",
            state: "ready",
            drop: None,
        };
        assert_eq!(advertisement.label(), "Windows");
    }

    #[test]
    fn the_host_label_is_dns_safe() {
        assert_eq!(sanitize_host_label("Mac \u{b7} NB1Z"), "mac-nb1z");
        assert_eq!(sanitize_host_label("  "), "oyna-host");
    }
}
