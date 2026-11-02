#![no_main]

//! The host `capabilities` JSON document (`HostFeatures` and its `HostDisplay`,
//! `HostWake`, `HostFiles` and `HostUdpInput` members in
//! `crates/viewer/src/sink.rs`).
//!
//! This document names displays, wake interfaces and file limits that a shell
//! shows and enforces, so serde must reject nothing it cannot represent and
//! must never panic or recurse without bound on hostile JSON.

use libfuzzer_sys::fuzz_target;
use oyna_viewer::HostFeatures;

fuzz_target!(|data: &[u8]| {
    let Some(features) = HostFeatures::parse(data) else {
        return;
    };

    // Touch every decoded field so the parse cannot be optimised away.
    let mut touched = u64::from(features.version)
        .wrapping_add(u64::from(features.audio))
        .wrapping_add(u64::from(features.clipboard))
        .wrapping_add(u64::from(features.frame_rate_control))
        .wrapping_add(u64::from(features.heartbeat));
    touched = touched.wrapping_add(
        features
            .audio_codecs
            .iter()
            .map(|codec| codec.len() as u64)
            .sum(),
    );
    for display in &features.displays {
        touched = touched.wrapping_add(u64::from(display.id));
        touched = touched.wrapping_add(u64::from(display.width));
        touched = touched.wrapping_add(u64::from(display.height));
        touched = touched.wrapping_add(display.name.len() as u64);
    }
    if let Some(wake) = &features.wake {
        touched = touched.wrapping_add(u64::from(wake.version));
        for interface in &wake.interfaces {
            touched = touched.wrapping_add(interface.mac.len() as u64);
            touched = touched.wrapping_add(interface.broadcast.len() as u64);
        }
    }
    if let Some(files) = features.files {
        touched = touched.wrapping_add(files.max_file_bytes);
        touched = touched.wrapping_add(files.max_transfer_bytes);
        touched = touched.wrapping_add(u64::from(files.max_files));
        touched = touched.wrapping_add(u64::from(files.chunk));
        touched = touched.wrapping_add(u64::from(files.window));
        touched = touched.wrapping_add(u64::from(files.is_usable()));
    }
    if let Some(udp_input) = features.udp_input {
        touched = touched.wrapping_add(u64::from(udp_input.version));
        touched = touched.wrapping_add(u64::from(udp_input.is_usable()));
    }
    std::hint::black_box(touched);
    std::hint::black_box(features.supports_opus());
    std::hint::black_box(features.supports_pcm());
});
