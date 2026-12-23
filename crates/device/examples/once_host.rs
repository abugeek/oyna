//! A throwaway host with a fresh identity, for trying "Just this once" from a
//! real viewer without touching the devices it already trusts.
//!
//! `cargo run -p oyna-device --example once_host -- 5911`
//!
//! It answers every pairing comparison with "Trust" (a viewer's "Just this
//! once" still wins), keeps its pairing offer open, and reports what each
//! connection turned out to be. It serves no video: a session is reported and
//! then closed.

#![allow(clippy::unwrap_used)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{PairingTier, Platform};
use oyna_device::{
    Accepted, DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest,
};
use tokio::net::TcpListener;

struct Trust;

impl PairingPrompt for Trust {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        println!(
            "compare {} with {} (answering Trust)",
            request.digits, request.peer_name
        );
        Box::pin(async { PairingAnswer::Accept(PairingTier::Saved) })
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port: u16 = std::env::args().nth(1).map_or(5911, |p| p.parse().unwrap());
    let dir = tempfile::tempdir()?;
    let runtime = Arc::new(DeviceRuntime::open(
        dir.path(),
        Arc::new(MemoryKeyStore::new()),
        "Once Test Host",
        Platform::Linux,
    )?);
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&runtime),
        None,
        Arc::new(Trust),
    ));
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    println!("once test host on port {port}");
    loop {
        acceptor.open_pairing_offer();
        let (stream, peer) = listener.accept().await?;
        let acceptor = Arc::clone(&acceptor);
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            match acceptor.accept(stream).await {
                Ok(Accepted::Paired(device)) => println!(
                    "{peer}: paired with {}; once={} stored={}",
                    device.name,
                    runtime.is_once(&device.public_key),
                    runtime.trust().lock().unwrap().devices().len()
                ),
                Ok(Accepted::Session(session)) => println!(
                    "{peer}: session from {}; once={} permissions={:?}",
                    session.peer.name,
                    runtime.is_once(&session.peer.public_key),
                    session.peer.permissions
                ),
                Ok(Accepted::OneOff(_)) => println!("{peer}: one-off request"),
                Ok(Accepted::Legacy(_)) => println!("{peer}: legacy client"),
                Ok(Accepted::Drop(_)) => println!("{peer}: a Drop, which this example refuses"),
                Err(error) => println!("{peer}: refused: {error}"),
            }
        });
    }
}
