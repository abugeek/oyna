//! Temporary end-to-end probe: a trusted device opens a real Windows host
//! session and decrypts one UDP media datagram with the exporter keys.
//!
//! Run with `cargo run -p orchardpane-windows-host --example device_session`.
//! It needs a desktop session and a hardware encoder, so it is manual.

#![cfg(target_os = "windows")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{DeviceId, DeviceKind, PairedPeer, Platform, StoreMode};
use oyna_device::{
    DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest, connect_session,
};
use oyna_transport::{HELLO_SESSION_KEYS, Receiver};
use oyna_windows_host::{HostArgs, run_with_shutdown};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

struct NoPrompt;

impl PairingPrompt for NoPrompt {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Reject })
    }
}

fn runtime(dir: &Path, name: &str) -> Arc<DeviceRuntime> {
    std::fs::create_dir_all(dir).expect("create data dir");
    Arc::new(
        DeviceRuntime::open(
            dir,
            Arc::new(MemoryKeyStore::new()),
            StoreMode::Personal,
            name,
            Platform::Windows,
        )
        .expect("device runtime"),
    )
}

fn peer_of(runtime: &DeviceRuntime, name: &str) -> PairedPeer {
    let key = <[u8; 32]>::try_from(runtime.identity().public_key()).expect("32-byte key");
    PairedPeer {
        public_key: key,
        device_id: DeviceId::from_public_key(&key),
        name: name.to_string(),
        platform: Platform::Windows,
    }
}

fn hello(udp_port: u16, session: u32) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u16.to_be_bytes()); // version
    payload.push(1); // H.264
    payload.push(0x02 | HELLO_SESSION_KEYS); // UDP + per-session keys
    payload.extend_from_slice(&1280u16.to_be_bytes());
    payload.extend_from_slice(&720u16.to_be_bytes());
    payload.extend_from_slice(&30u16.to_be_bytes());
    payload.extend_from_slice(&8_000u32.to_be_bytes());
    payload.push(72);
    payload.extend_from_slice(&udp_port.to_be_bytes());
    payload.extend_from_slice(&session.to_be_bytes());

    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(b"OYN1");
    out.push(1); // TYPE_HELLO
    out.push(0);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::temp_dir().join(format!("orchard-device-probe-{}", std::process::id()));
    let host = runtime(&base.join("host"), "Probe Host");
    let viewer = runtime(&base.join("viewer"), "Probe Viewer");
    {
        let mut trust = host.trust().lock().unwrap();
        trust.add_paired(
            &peer_of(&viewer, "Probe Viewer"),
            Platform::Windows,
            DeviceKind::Personal,
            1,
        )?;
    }
    {
        let mut trust = viewer.trust().lock().unwrap();
        trust.add_paired(
            &peer_of(&host, "Probe Host"),
            Platform::Windows,
            DeviceKind::Personal,
            1,
        )?;
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);

    let acceptor = Arc::new(HostAcceptor::new(host, None, Arc::new(NoPrompt)));
    let args = HostArgs {
        bind: "127.0.0.1".to_string(),
        port,
        monitor: 0,
        max_viewers: 1,
        device: Some(acceptor),
        ..HostArgs::default()
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        if let Err(error) = run_with_shutdown(args, shutdown_rx).await {
            eprintln!("host stopped: {error}");
        }
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let udp_port = udp.local_addr()?.port();
    let session = 0x1234_5678u32;

    let (mut tls, secrets) =
        connect_session(TcpStream::connect(("127.0.0.1", port)).await?, &viewer)
            .await
            .map_err(|error| format!("device session: {error}"))?;
    println!("device session established");
    tls.write_all(&hello(udp_port, session)).await?;

    let mut header = [0u8; 16];
    tls.read_exact(&mut header).await?;
    assert_eq!(&header[..4], b"OYN1");
    assert_eq!(header[4], 2, "expected a hello ack");
    let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    let mut payload = vec![0u8; length];
    tls.read_exact(&mut payload).await?;
    println!("ack status={} transport={}", payload[0], payload[22]);
    assert_eq!(payload[0], 0, "host refused the stream");
    let nonce: [u8; 16] = payload[25..41].try_into()?;
    assert_eq!(
        nonce, secrets.media_nonce,
        "ack nonce differs from exporter"
    );
    println!("ack carries the exporter nonce");

    let mut receiver =
        Receiver::with_session_keys(session, &secrets.media_secret, &secrets.media_nonce)
            .map_err(|error| format!("receiver: {error}"))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut buffer = [0u8; 2048];
    let mut datagrams = 0;
    while Instant::now() < deadline {
        let (size, _) =
            match tokio::time::timeout(Duration::from_secs(2), udp.recv_from(&mut buffer)).await {
                Ok(Ok(datagram)) => datagram,
                Ok(Err(error)) => return Err(error.into()),
                Err(_) => continue,
            };
        datagrams += 1;
        match receiver.ingest_datagram(&buffer[..size], Instant::now()) {
            Ok(_) => {
                println!(
                    "decrypted authenticated media datagram ({size} bytes, {datagrams} received)"
                );
                let _ = shutdown_tx.send(true);
                let _ = std::fs::remove_dir_all(&base);
                return Ok(());
            }
            Err(error) => {
                println!("datagram {datagrams} did not decode: {error}");
            }
        }
    }
    Err("no authenticated media datagram arrived".into())
}
