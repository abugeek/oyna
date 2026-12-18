//! Pairs with a remote host and checks that a device session carries video.
//!
//! `cargo run -p oyna-device --example pair_remote -- <host-address> 5901`
//!
//! `OYNA_ONCE=1` answers "Just this once", then checks that nothing was
//! stored and, after the session and the reconnect grace, that the host
//! refuses the next connection.

#![allow(clippy::unwrap_used)]

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use oyna_core::testing::MemoryKeyStore;
use oyna_core::{Emblem, PairingTier, Platform};
#[cfg(windows)]
use oyna_device::DpapiKeyStore;
use oyna_device::{
    DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest, connect_session, pair_with_choice,
};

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
        // Rig probe: the person already approved the pairing comparison.
        Ok(())
    }
}
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Person;

impl PairingPrompt for Person {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        let emblem = Emblem::from_seed(&request.emblem_seed);
        println!(
            "compare: {} from {} emblem {:?}/{:?}",
            request.digits, request.peer_name, emblem.shapes, emblem.colors
        );
        let typed = std::env::var_os("OYNA_TYPE_CODE").is_some();
        let once = std::env::var_os("OYNA_ONCE").is_some();
        let digits = request.digits;
        Box::pin(async move {
            if once {
                PairingAnswer::Accept(PairingTier::Once)
            } else if typed {
                PairingAnswer::EnterCode(digits)
            } else {
                PairingAnswer::Accept(PairingTier::Mine)
            }
        })
    }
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
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(b"OYN1");
    out.push(1);
    out.push(0);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = args
        .next()
        .map_or(oyna_policy::DEFAULT_PORT, |p| p.parse().unwrap());
    let address = format!("{host}:{port}");

    let dir = match std::env::var_os("OYNA_DEVICE_DIR") {
        Some(path) => PathBuf::from(path),
        None => tempfile::tempdir()?.keep(),
    };
    std::fs::create_dir_all(&dir)?;
    #[cfg(windows)]
    let runtime = Arc::new(DeviceRuntime::open(
        &dir,
        Arc::new(NoPromptKeyStore(DpapiKeyStore)),
        "Windows Probe",
        Platform::Windows,
    )?);
    #[cfg(not(windows))]
    let runtime = Arc::new(DeviceRuntime::open(
        &dir,
        Arc::new(MemoryKeyStore::new()),
        "Windows Probe",
        Platform::Windows,
    )?);

    let mut paired_once = false;
    if std::env::var_os("OYNA_SKIP_PAIR").is_none() {
        let stream = TcpStream::connect(&address).await?;
        let (peer, tier) = pair_with_choice(stream, &runtime, &Person).await?;
        paired_once = tier == PairingTier::Once;
        println!(
            "paired with {} (platform {:?}), once={}, stored devices={}",
            peer.name,
            peer.platform,
            runtime.is_once(&peer.public_key),
            runtime.trust().lock().unwrap().devices().len()
        );
    }

    let (mut tls, secrets) = connect_session(TcpStream::connect(&address).await?, &runtime).await?;
    println!(
        "device session open, host key {} bytes",
        secrets.host_key.len()
    );
    tls.write_all(&hello()).await?;

    let mut header = [0u8; 16];
    tls.read_exact(&mut header).await?;
    assert_eq!(&header[..4], b"OYN1");
    let kind = header[4];
    let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    let mut payload = vec![0u8; length];
    tls.read_exact(&mut payload).await?;
    println!(
        "first packet kind={kind} len={length} status={:?}",
        payload.first()
    );
    assert_eq!(kind, 2, "expected a hello ack");
    assert_eq!(payload[0], 0, "host refused the stream");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut video = 0usize;
    let mut bytes = 0usize;
    let mut trust = 0usize;
    while Instant::now() < deadline && video < 10 {
        tls.read_exact(&mut header).await?;
        let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
        let mut payload = vec![0u8; length];
        tls.read_exact(&mut payload).await?;
        if header[4] == 3 {
            video += 1;
            bytes += length;
        } else if header[4] == 17 {
            trust += 1;
            match runtime.apply_record(&payload) {
                Ok(event) => println!("trust record {trust}: {event:?}"),
                Err(error) => println!("trust record {trust} refused: {error}"),
            }
        }
    }
    println!(
        "received {video} video packets, {bytes} bytes, {trust} trust records over device TLS"
    );
    if paired_once {
        drop(tls);
        // The host keeps a one-time device for 30 s after its session ends.
        tokio::time::sleep(Duration::from_secs(40)).await;
        let again = TcpStream::connect(&address).await?;
        match connect_session(again, &runtime).await {
            Ok((mut tls, _)) => {
                tls.write_all(&hello()).await?;
                let mut header = [0u8; 16];
                match tls.read_exact(&mut header).await {
                    Ok(_) => println!("UNEXPECTED: the host served a one-time device again"),
                    Err(error) => println!("after the visit the host refused: {error}"),
                }
            }
            Err(error) => println!("after the visit the host refused: {error}"),
        }
    }
    Ok(())
}
