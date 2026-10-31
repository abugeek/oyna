#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use orchardpane_core::testing::MemoryKeyStore;
use orchardpane_core::{Permissions, Platform, StoreMode, LOCKOUT, MAX_REJECTIONS};
use orchardpane_pairing::HostIdentity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::*;

struct Dev {
    runtime: Arc<DeviceRuntime>,
    _dir: tempfile::TempDir,
}

fn dev(name: &str) -> Dev {
    let dir = tempfile::tempdir().unwrap();
    let runtime = DeviceRuntime::open(
        dir.path(),
        Arc::new(MemoryKeyStore::new()),
        StoreMode::Personal,
        name,
        Platform::Windows,
    )
    .unwrap();
    Dev {
        runtime: Arc::new(runtime),
        _dir: dir,
    }
}

/// A person who answers the comparison with a fixed answer and remembers what
/// they were shown.
struct Person {
    answer: bool,
    shown: Mutex<Vec<PairingRequest>>,
}

impl Person {
    fn new(answer: bool) -> Arc<Self> {
        Arc::new(Self {
            answer,
            shown: Mutex::new(Vec::new()),
        })
    }
}

impl PairingPrompt for Person {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        self.shown.lock().unwrap().push(request);
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

async fn listen() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

fn accept_one(
    host: &Arc<HostAcceptor>,
    listener: TcpListener,
) -> JoinHandle<Result<Accepted, DeviceError>> {
    let host = Arc::clone(host);
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        host.accept(stream).await
    })
}

fn host_of(dev: &Dev, person: &Arc<Person>) -> Arc<HostAcceptor> {
    Arc::new(HostAcceptor::new(
        Arc::clone(&dev.runtime),
        None,
        Arc::clone(person) as Arc<dyn PairingPrompt>,
    ))
}

/// Pairs `viewer` with `host` and checks both ends stored each other.
async fn pair(host: &Arc<HostAcceptor>, host_dev: &Dev, viewer: &Dev, viewer_person: &Person) {
    host.open_pairing_offer();
    let (listener, address) = listen().await;
    let served = accept_one(host, listener);
    let peer = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        viewer_person,
    )
    .await
    .unwrap();
    assert_eq!(peer.name, host_dev.runtime.name());
    assert!(matches!(
        served.await.unwrap().unwrap(),
        Accepted::Paired(_)
    ));
}

fn trusts(a: &Dev, b: &Dev) -> bool {
    let key = b.runtime.identity().public_key();
    a.runtime
        .trust()
        .lock()
        .unwrap()
        .devices()
        .iter()
        .any(|d| d.public_key.as_slice() == key)
}

#[tokio::test]
async fn two_devices_pair_by_comparing_then_open_sessions() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host_person = Person::new(true);
    let viewer_person = Person::new(true);
    let host = host_of(&host_dev, &host_person);

    pair(&host, &host_dev, &viewer, &viewer_person).await;
    assert!(trusts(&host_dev, &viewer) && trusts(&viewer, &host_dev));

    // Both people were shown the same code.
    let (a, b) = (
        host_person.shown.lock().unwrap()[0].clone(),
        viewer_person.shown.lock().unwrap()[0].clone(),
    );
    assert_eq!(a.digits, b.digits);
    assert_eq!(a.emblem_seed, b.emblem_seed);
    assert_eq!(
        (a.peer_name.as_str(), b.peer_name.as_str()),
        ("Laptop", "Study PC")
    );

    // A session now needs no code.
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (mut tls, secrets) =
        connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::Session(mut session) = served.await.unwrap().unwrap() else {
        panic!("expected a session");
    };
    assert_eq!(session.media_secret, secrets.media_secret);
    assert_eq!(session.media_nonce, secrets.media_nonce);
    assert_eq!(session.peer.name, "Laptop");
    assert!(session.peer.permissions.contains(Permissions::ALL_PERSONAL));
    assert_eq!(
        secrets.host_key.as_slice(),
        host_dev.runtime.identity().public_key()
    );

    tls.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    session.stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
}

#[tokio::test]
async fn every_session_gets_its_own_media_secret() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    pair(&host, &host_dev, &viewer, &Person::new(true)).await;

    let mut secrets = Vec::new();
    for _ in 0..2 {
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let (_tls, s) =
            connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
                .await
                .unwrap();
        served.await.unwrap().unwrap();
        secrets.push(s.media_secret);
    }
    assert_ne!(secrets[0], secrets[1]);
}

#[tokio::test]
async fn a_revoked_device_cannot_open_a_session() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    pair(&host, &host_dev, &viewer, &Person::new(true)).await;

    let viewer_key = viewer.runtime.public_key();
    host_dev
        .runtime
        .trust()
        .lock()
        .unwrap()
        .revoke(&viewer_key, host_dev.runtime.identity(), 1)
        .unwrap();

    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    // The viewer still trusts the host, so its side of the handshake passes...
    let (mut tls, _) = connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
        .await
        .unwrap();
    // ...and the host refuses it.
    assert!(served.await.unwrap().is_err());
    tls.write_all(b"ping").await.ok();
    let mut buf = [0u8; 1];
    assert!(tls.read_exact(&mut buf).await.is_err());
}

#[tokio::test]
async fn a_viewer_refuses_a_host_it_does_not_know() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    let (listener, address) = listen().await;
    let _served = accept_one(&host, listener);
    let result = connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn pairing_needs_an_open_offer() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let result = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &*Person::new(true),
    )
    .await;
    assert!(result.is_err());
    assert!(matches!(
        served.await.unwrap().unwrap_err(),
        DeviceError::NoOffer
    ));
    assert!(!trusts(&host_dev, &viewer));
}

#[tokio::test]
async fn either_person_can_decline() {
    for (host_says, viewer_says) in [(false, true), (true, false)] {
        let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
        let host = host_of(&host_dev, &Person::new(host_says));
        host.open_pairing_offer();
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let result = pair_with(
            TcpStream::connect(address).await.unwrap(),
            &viewer.runtime,
            &*Person::new(viewer_says),
        )
        .await;
        assert!(result.is_err());
        assert!(served.await.unwrap().is_err());
        assert!(!trusts(&host_dev, &viewer));
        assert!(!trusts(&viewer, &host_dev));
    }
}

#[tokio::test]
async fn five_declined_attempts_lock_pairing_out() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(false));
    host.open_pairing_offer();
    for _ in 0..MAX_REJECTIONS {
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let _ = pair_with(
            TcpStream::connect(address).await.unwrap(),
            &viewer.runtime,
            &*Person::new(true),
        )
        .await;
        assert!(served.await.unwrap().is_err());
    }
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let _ = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &*Person::new(true),
    )
    .await;
    assert!(matches!(
        served.await.unwrap().unwrap_err(),
        DeviceError::Offer(_)
    ));
    let _ = LOCKOUT;
}

// ---- old pinned-code clients ----

struct LegacyHost {
    dev: Dev,
    acceptor: Arc<HostAcceptor>,
    key: orchardpane_pairing::PairingKey,
    _key_dir: tempfile::TempDir,
}

fn legacy_host() -> LegacyHost {
    let key_dir = tempfile::tempdir().unwrap();
    let identity = HostIdentity::load_or_create(&key_dir.path().join("host.key")).unwrap();
    let key = identity.pairing_key().clone();
    let dev = dev("Study PC");
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&dev.runtime),
        Some(Arc::new(identity)),
        Person::new(true) as Arc<dyn PairingPrompt>,
    ));
    LegacyHost {
        dev,
        acceptor,
        key,
        _key_dir: key_dir,
    }
}

#[tokio::test]
async fn a_long_code_connection_upgrades_and_the_next_one_needs_no_code() {
    let host = legacy_host();
    let viewer = dev("Laptop");

    let (listener, address) = listen().await;
    let served = accept_one(&host.acceptor, listener);
    let (_tls, upgraded) =
        connect_legacy(|| TcpStream::connect(address), &host.key, &viewer.runtime)
            .await
            .unwrap();
    let upgraded = upgraded.expect("the host supports the upgrade");
    assert_eq!(upgraded.name, "Study PC");
    let Accepted::Legacy(legacy) = served.await.unwrap().unwrap() else {
        panic!("expected a legacy connection");
    };
    assert_eq!(legacy.token, *host.key.token());
    assert_eq!(legacy.upgraded.unwrap().name, "Laptop");
    assert!(trusts(&host.dev, &viewer) && trusts(&viewer, &host.dev));

    // From now on: no code.
    let (listener, address) = listen().await;
    let served = accept_one(&host.acceptor, listener);
    connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
        .await
        .unwrap();
    assert!(matches!(
        served.await.unwrap().unwrap(),
        Accepted::Session(_)
    ));
}

#[tokio::test]
async fn an_old_viewer_without_identities_still_connects() {
    let host = legacy_host();
    let (listener, address) = listen().await;
    let served = accept_one(&host.acceptor, listener);
    orchardpane_pairing::open_paired(TcpStream::connect(address).await.unwrap(), &host.key)
        .await
        .unwrap();
    let Accepted::Legacy(legacy) = served.await.unwrap().unwrap() else {
        panic!("expected a legacy connection");
    };
    assert!(legacy.upgraded.is_none());
}

#[tokio::test]
async fn a_host_without_a_long_code_refuses_old_viewers() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    let key_dir = tempfile::tempdir().unwrap();
    let other = HostIdentity::load_or_create(&key_dir.path().join("x.key")).unwrap();
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let result = connect_legacy(
        || TcpStream::connect(address),
        other.pairing_key(),
        &viewer.runtime,
    )
    .await;
    assert!(result.is_err());
    assert!(matches!(
        served.await.unwrap().unwrap_err(),
        DeviceError::UnknownName
    ));
}
