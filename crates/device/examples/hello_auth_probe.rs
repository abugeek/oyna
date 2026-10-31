//! Prompts for the Windows Hello unlock and prints the result.
//!
//! `cargo run -p orchardpane-device --example hello_auth_probe`

#![cfg(target_os = "windows")]

use oyna_core::KeyStore;

fn main() {
    match oyna_device::DpapiKeyStore.authenticate("OrchardPane test") {
        Ok(()) => println!("unlock: verified"),
        Err(error) => println!("unlock: {error}"),
    }
}
