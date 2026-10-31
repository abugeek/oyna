//! A trusted viewer that answers a headless host's one-off approval requests.
//!
//! `cargo run -p orchardpane-device --example approve_remote -- <host> <port> <dir>`
//!
//! Pair once with `ORCHARD_PAIR=1` while the host has an offer open, then run
//! it before the stranger requests access. It signs one approval and exits.

#![allow(clippy::unwrap_used)]

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oyna_core::{Emblem, Permissions, Platform, StoreMode};
#[cfg(windows)]
use oyna_device::DpapiKeyStore;
use oyna_device::{
    DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest, connect_session, pair_with,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[cfg(windows)]
#[derive(Debug)]
struct NoPromptKeyStore(DpapiKeyStore);

#[cfg(windows)]
impl oyna_core::KeyStore for NoPromptKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.0.seal(plaintext)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.0.unseal(sealed)
    }

    fn authenticate(&self, _reason: &str) -> Result<(), oyna_core::KeyStoreError> {
        // Rig probe: a person approved the comparison when pairing.
        Ok(())
    }
}

struct Accept;

impl PairingPrompt for Accept {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        let emblem = Emblem::from_seed(&request.emblem_seed);
        println!(
            "compare: {} from {} emblem {:?}/{:?}",
            request.digits, request.peer_name, emblem.shapes, emblem.colors
        );
        Box::pin(async { PairingAnswer::Accept })
    }
}

fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(b"OYN1");
    out.push(kind);
    out.push(0);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn hello() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.push(1); // H.264
    payload.push(0); // TCP
    payload.extend_from_slice(&1280u16.to_be_bytes());
    payload.extend_from_slice(&720u16.to_be_bytes());
    payload.extend_from_slice(&30u16.to_be_bytes());
    payload.extend_from_slice(&8_000u32.to_be_bytes());
    payload.push(72);
    packet(1, &payload)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = args.next().map_or(5901, |p| p.parse().unwrap());
    let dir = PathBuf::from(args.next().unwrap_or_else(|| "approver-device".to_string()));
    std::fs::create_dir_all(&dir)?;
    let address = format!("{host}:{port}");

    #[cfg(windows)]
    let runtime = Arc::new(DeviceRuntime::open(
        &dir,
        Arc::new(NoPromptKeyStore(DpapiKeyStore)),
        StoreMode::Personal,
        "Approver",
        Platform::Windows,
    )?);
    #[cfg(not(windows))]
    let runtime = Arc::new(DeviceRuntime::open(
        &dir,
        Arc::new(oyna_core::testing::MemoryKeyStore::new()),
        StoreMode::Personal,
        "Approver",
        Platform::Windows,
    )?);

    if std::env::var_os("ORCHARD_PAIR").is_some() {
        let stream = TcpStream::connect(&address).await?;
        let peer = pair_with(stream, &runtime, &Accept).await?;
        println!("paired with {} ({:?})", peer.name, peer.platform);
    }

    let (mut tls, _) = connect_session(TcpStream::connect(&address).await?, &runtime).await?;
    println!("trusted session open; waiting for an approval request");
    tls.write_all(&hello()).await?;

    let mut header = [0u8; 16];
    loop {
        tls.read_exact(&mut header).await?;
        let kind = header[4];
        let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
        let mut payload = vec![0u8; length];
        tls.read_exact(&mut payload).await?;
        match kind {
            18 => {
                let approval = runtime.approve_request(&payload, Permissions::ALL_PERSONAL)?;
                tls.write_all(&packet(19, &approval)).await?;
                println!("signed approval for a one-off request");
                tokio::time::sleep(Duration::from_secs(2)).await;
                return Ok(());
            }
            2 => println!("hello ack"),
            _ => {}
        }
    }
}
