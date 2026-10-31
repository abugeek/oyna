//! Prints the trusted devices in a device directory.
//!
//! `cargo run -p orchardpane-device --example dump_trust -- <device-dir>`

#![cfg(target_os = "windows")]
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use oyna_device::DeviceRuntime;

fn main() {
    let dir = std::env::args().nth(1).map_or_else(
        || std::env::temp_dir().join("orchard-pair-host"),
        PathBuf::from,
    );
    let runtime = DeviceRuntime::open_windows(&dir, "Study PC").unwrap();
    println!("device: {}", runtime.name());
    let trust = runtime.trust().lock().unwrap();
    for device in trust.devices() {
        println!(
            "{} key={} platform={:?} permissions={:?} introduced_by={:?}",
            device.name,
            device.device_id(),
            device.platform,
            device.permissions,
            device.introduced_by.map(|key| hex(&key))
        );
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
