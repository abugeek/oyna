//! The Mac's mDNS advertiser: DNS-SD against the system responder.
//!
//! Plan 14 section A keeps the advertisement neutral: a stranger sees the
//! service type, the port, the rotating instance label ("Mac · 7F2K") and three
//! TXT keys (`rid`, `role`, `state`, `ver`). The machine name, the permanent
//! uuid, the OS tag, the codecs and the capability list are all learned after
//! the handshake, so nothing in the record links this Mac across days.
//!
//! `mdns-sd` cannot do this on macOS: it registers without error but publishes
//! nothing that the system responder (and therefore Network.framework, and the
//! Windows viewer) can see. [`sys::DnsRegistration`] calls `DNSServiceRegister`
//! directly, which is what the Swift host's `NetService` uses underneath.

use std::sync::Mutex;

use oyna_core::neutral_label;
use oyna_host_engine::{AdvertiseInfo, Advertiser};

use crate::sys::DnsRegistration;

/// Advertises this Mac while the engine runs.
#[derive(Debug, Default)]
pub struct DnsSdAdvertiser {
    registration: Mutex<Option<DnsRegistration>>,
}

impl DnsSdAdvertiser {
    /// An advertiser that registers on the first [`Advertiser::register`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Advertiser for DnsSdAdvertiser {
    fn register(&self, info: &AdvertiseInfo<'_>) -> Result<(), String> {
        let device_name = info.instance_name.trim();
        let label = if device_name.is_empty() {
            match info.rid {
                Some(rid) => neutral_label("Mac", &rid),
                None => "Mac".to_string(),
            }
        } else {
            device_name.to_string()
        };
        let txt = info.txt_record();
        let registration = DnsRegistration::register(&label, info.port, &txt)?;
        if let Ok(mut slot) = self.registration.lock() {
            // Replacing drops the previous registration, which withdraws it.
            *slot = Some(registration);
        }
        Ok(())
    }

    fn unregister(&self) {
        if let Ok(mut slot) = self.registration.lock() {
            slot.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_withdraws_against_the_system_responder() {
        // The system responder is available in a normal user session; this
        // proves the FFI shape and the reference lifecycle, not mDNS delivery.
        let registration = DnsRegistration::register("Oyna Test · 0000", 5999, b"\x09role=host")
            .expect("DNSServiceRegister should accept a neutral label");
        drop(registration);
    }
}
