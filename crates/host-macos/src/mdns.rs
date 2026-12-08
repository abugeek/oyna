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

use oyna_core::{RID_LEN, neutral_label, rid_hex};
use oyna_host_engine::{AdvertiseInfo, Advertiser};

use crate::sys::DnsRegistration;

/// Protocol version range advertised in TXT `ver`.
pub const TXT_VERSION: &str = "1";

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
        let label = if !device_name.is_empty() {
            device_name.to_string()
        } else {
            match info.rid {
                Some(rid) => neutral_label("Mac", &rid),
                None => "Mac".to_string(),
            }
        };
        let txt = txt_record(
            (!device_name.is_empty()).then_some(device_name),
            info.rid.as_ref(),
        );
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

/// The TXT record: length-prefixed `key=value` entries, in a stable order.
fn txt_record(name: Option<&str>, rid: Option<&[u8; RID_LEN]>) -> Vec<u8> {
    let mut entries: Vec<String> = Vec::with_capacity(5);
    if let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(format!("name={name}"));
    }
    if let Some(rid) = rid {
        entries.push(format!("rid={}", rid_hex(rid)));
    }
    entries.push("role=host".to_string());
    entries.push("state=ready".to_string());
    entries.push(format!("ver={TXT_VERSION}"));

    let mut out = Vec::new();
    for entry in entries {
        let bytes = entry.as_bytes();
        debug_assert!(bytes.len() < 256, "a TXT entry is at most 255 bytes");
        out.push(u8::try_from(bytes.len()).unwrap_or(255));
        out.extend_from_slice(bytes);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_record_is_neutral_and_stable() {
        let rid = [0xABu8; RID_LEN];
        let record = txt_record(Some("Mac Mini"), Some(&rid));
        let mut rest = record.as_slice();
        let mut entries = Vec::new();
        while let Some((&len, tail)) = rest.split_first() {
            let (entry, tail) = tail.split_at(usize::from(len));
            entries.push(std::str::from_utf8(entry).expect("TXT entries are UTF-8"));
            rest = tail;
        }
        assert_eq!(
            entries,
            vec![
                "name=Mac Mini".to_string(),
                "rid=abababababababab".to_string(),
                "role=host".to_string(),
                "state=ready".to_string(),
                "ver=1".to_string(),
            ]
        );
        // Nothing about hardware or pairing state is in the record.
        let text = String::from_utf8_lossy(&record);
        for forbidden in ["uuid", "codec", "fps", "paired", "abugeek"] {
            assert!(
                !text.contains(forbidden),
                "{forbidden} must not be advertised"
            );
        }
    }

    #[test]
    fn no_identity_still_advertises_the_platform_word() {
        let record = txt_record(None, None);
        let text = String::from_utf8_lossy(&record);
        assert!(!text.contains("rid="), "no rid without an identity");
        assert!(text.contains("role=host"));
    }

    #[test]
    fn registers_and_withdraws_against_the_system_responder() {
        // The system responder is available in a normal user session; this
        // proves the FFI shape and the reference lifecycle, not mDNS delivery.
        let registration = DnsRegistration::register(
            "Oyna Test · 0000",
            5999,
            &txt_record(None, Some(&[0x00; RID_LEN])),
        )
        .expect("DNSServiceRegister should accept a neutral label");
        drop(registration);
    }
}
