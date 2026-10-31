//! Exercises the Windows key store and reports whether the TPM wrapper was used.
//!
//! `cargo run -p orchardpane-device --example keystore_probe`

#![cfg(target_os = "windows")]

use oyna_core::KeyStore;

fn main() {
    let store = oyna_device::DpapiKeyStore;
    match store.seal_with_tpm(b"orchardpane keystore probe") {
        Ok(sealed) => println!("TPM path sealed {} bytes", sealed.len()),
        Err(error) => println!("TPM path unavailable: {error}"),
    }
    let sealed = match store.seal(b"orchardpane keystore probe") {
        Ok(sealed) => sealed,
        Err(error) => {
            println!("seal failed: {error}");
            return;
        }
    };
    let kind = if sealed.starts_with(b"OPT1") {
        "TPM/CNG + AES-GCM"
    } else {
        "DPAPI"
    };
    println!("sealed {} bytes with {kind}", sealed.len());
    match store.unseal(&sealed) {
        Ok(plain) => println!("unsealed: {}", String::from_utf8_lossy(&plain)),
        Err(error) => println!("unseal failed: {error}"),
    }
}
