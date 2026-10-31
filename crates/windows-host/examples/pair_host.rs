//! A Windows host that accepts the pairing comparison automatically, for
//! trying the Android/desktop viewers without clicking the host dialog.
//!
//! `cargo run -p oyna-windows-host --example pair_host -- <device-dir>`

#![cfg(target_os = "windows")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_windows_host::{HostArgs, run_with_shutdown};

struct AutoAccept;

impl PairingPrompt for AutoAccept {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        println!(
            "pairing request from {}: {} ({} automatically)",
            request.peer_name,
            request.digits,
            if std::env::var_os("OYNA_SHOW_ONLY").is_some() {
                "showing only, type it on the other device"
            } else {
                "accepted"
            }
        );
        let answer = if std::env::var_os("OYNA_SHOW_ONLY").is_some() {
            PairingAnswer::ShowOnly
        } else {
            PairingAnswer::Accept
        };
        Box::pin(async move { answer })
    }
}

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).map_or_else(
        || std::env::temp_dir().join("oyna-pair-host"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(DeviceRuntime::open_windows(&dir, "Study PC").unwrap());
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&runtime),
        None,
        Arc::new(AutoAccept),
    ));
    acceptor.open_pairing_offer();
    println!(
        "host ready in {} on port 5901 with a pairing offer open",
        dir.display()
    );

    // Test harness: `devices` lists trusted devices and `revoke <name>` adds a
    // signed revocation, which is sent on the next device session.
    let commands = Arc::clone(&runtime);
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let command = line.trim();
            if command == "devices" {
                for device in commands.trust().lock().unwrap().devices() {
                    println!(
                        "{} {:?} {:?}",
                        device.name, device.platform, device.permissions
                    );
                }
            } else if let Some(name) = command.strip_prefix("revoke ") {
                let key = commands
                    .trust()
                    .lock()
                    .unwrap()
                    .devices()
                    .into_iter()
                    .find(|device| device.name == name.trim())
                    .map(|device| device.public_key);
                match key {
                    Some(key) => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |duration| duration.as_secs());
                        let mut trust = commands.trust().lock().unwrap();
                        match trust.revoke(&key, commands.identity(), now) {
                            Ok(record) => {
                                println!("revoked {name} ({} bytes)", record.encode().len());
                            }
                            Err(error) => println!("revoke failed: {error}"),
                        }
                    }
                    None => println!("no device named {name}"),
                }
            } else if !command.is_empty() {
                println!("commands: devices | revoke <name>");
            }
        }
    });
    let args = HostArgs {
        bind: "0.0.0.0".to_string(),
        port: 5901,
        opus: false,
        device: Some(acceptor),
        ..HostArgs::default()
    };
    let (_tx, rx) = tokio::sync::watch::channel(false);
    if let Err(error) = run_with_shutdown(args, rx).await {
        eprintln!("host: {error}");
    }
}
