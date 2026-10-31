//! Prints whether Windows Hello can verify this user, without prompting.
//!
//! `cargo run -p orchardpane-device --example hello_probe`

#![cfg(target_os = "windows")]

use windows::Security::Credentials::UI::{UserConsentVerifier, UserConsentVerifierAvailability};

fn main() {
    let availability =
        UserConsentVerifier::CheckAvailabilityAsync().and_then(|operation| operation.join());
    match availability {
        Ok(value) => println!(
            "Windows Hello availability: {} ({:?})",
            value.0,
            if value == UserConsentVerifierAvailability::Available {
                "available"
            } else {
                "not available"
            }
        ),
        Err(error) => println!("Windows Hello query failed: {error}"),
    }
}
