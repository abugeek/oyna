#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{DeviceKind, LOCKOUT, MAX_REJECTIONS, PairingTier, Permissions, Platform};
use oyna_pairing::HostIdentity;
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
    answer: PairingAnswer,
    shown: Mutex<Vec<PairingRequest>>,
}

impl Person {
    fn new(answer: bool) -> Arc<Self> {
        Self::with_answer(if answer {
            PairingAnswer::Accept(PairingTier::Mine)
        } else {
            PairingAnswer::Reject
        })
    }

    fn with_answer(answer: PairingAnswer) -> Arc<Self> {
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
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        self.shown.lock().unwrap().push(request);
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
}

/// A viewer that waits for the code shown on the host's dialog, then types it.
struct Typist(Arc<Mutex<Option<String>>>);

impl PairingPrompt for Typist {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            loop {
                if let Some(code) = self.0.lock().unwrap().clone() {
                    return PairingAnswer::EnterCode(code);
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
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

/// Either person choosing "Just this once" makes both ends keep the other in
/// memory only, without an unlock, and a session still opens with no code.
#[tokio::test]
async fn a_once_pairing_opens_a_session_but_stores_nothing() {
    for host_chooses_once in [true, false] {
        let (host_dev, viewer) = (dev("Study PC"), dev("Student laptop"));
        let (host_answer, viewer_answer) = if host_chooses_once {
            (
                PairingAnswer::Accept(PairingTier::Once),
                PairingAnswer::Accept(PairingTier::Mine),
            )
        } else {
            (
                PairingAnswer::Accept(PairingTier::Mine),
                PairingAnswer::Accept(PairingTier::Once),
            )
        };
        let host_person = Person::with_answer(host_answer);
        let viewer_person = Person::with_answer(viewer_answer);
        let host = host_of(&host_dev, &host_person);

        pair(&host, &host_dev, &viewer, &viewer_person).await;
        assert!(!trusts(&host_dev, &viewer), "host stored a once device");
        assert!(!trusts(&viewer, &host_dev), "viewer stored a once host");
        let viewer_key: [u8; 32] = viewer.runtime.identity().public_key().try_into().unwrap();
        let host_key: [u8; 32] = host_dev.runtime.identity().public_key().try_into().unwrap();
        assert!(host_dev.runtime.is_once(&viewer_key));
        assert!(viewer.runtime.is_once(&host_key));

        // The session opens like a trusted one.
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let (_tls, secrets) =
            connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
                .await
                .unwrap();
        assert_eq!(secrets.host_key, host_key);
        match served.await.unwrap().unwrap() {
            Accepted::Session(session) => {
                assert_eq!(session.peer.public_key, viewer_key);
                assert!(!session.peer.permissions.contains(Permissions::FILES));
            }
            other => panic!("expected a session, got {other:?}"),
        }

        // Once the host forgets it, the next connection is refused.
        assert!(host_dev.runtime.forget_once(&viewer_key));
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let viewer_side =
            connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime).await;
        let host_side = served.await.unwrap();
        assert!(viewer_side.is_err() || host_side.is_err());
        assert!(host_side.is_err(), "a forgotten once device got back in");
    }
}

/// Two devices that already trust each other pair "Just this once": both keep
/// their stored trust, and the viewer still learns the visit was one-time, so
/// the app does not file the host as newly added.
#[tokio::test]
async fn a_once_pairing_between_stored_devices_reports_once_and_keeps_trust() {
    let (host_dev, viewer) = (dev("Phone"), dev("Mac"));
    let host = host_of(&host_dev, &Person::new(true));
    pair(&host, &host_dev, &viewer, &Person::new(true)).await;
    assert!(trusts(&host_dev, &viewer) && trusts(&viewer, &host_dev));

    host.open_pairing_offer();
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (_, tier) = pair_with_choice(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &*Person::with_answer(PairingAnswer::Accept(PairingTier::Once)),
    )
    .await
    .unwrap();
    served.await.unwrap().unwrap();
    assert_eq!(
        tier,
        PairingTier::Once,
        "the choice must be reported even for a stored host"
    );
    assert!(trusts(&host_dev, &viewer) && trusts(&viewer, &host_dev));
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
    // Plan 16 MD2: both ends derive the same per-stream keys, and they differ
    // from the session's own key and from each other.
    let host_stream_one = session.stream_keys(1).unwrap();
    let viewer_stream_one = oyna_core::stream_session_keys(&**tls.get_ref().1, 1).unwrap();
    assert_eq!(host_stream_one.media_secret, viewer_stream_one.media_secret);
    assert_eq!(host_stream_one.nonce, viewer_stream_one.nonce);
    assert_ne!(host_stream_one.media_secret, session.media_secret);
    assert_ne!(
        host_stream_one.media_secret,
        session.stream_keys(2).unwrap().media_secret
    );
    assert!(
        session.stream_keys(0).is_err(),
        "stream 0 is the session itself"
    );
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

/// Plan 18 SC1: a reconnect after a blip is a resumed TLS 1.3 handshake, and
/// the resumed session still reports the host's identity key on the viewer and
/// the viewer's on the host.
#[tokio::test]
async fn a_reconnect_resumes_tls_and_still_reports_the_same_keys() {
    use rustls::HandshakeKind;

    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    pair(&host, &host_dev, &viewer, &Person::new(true)).await;

    // The first session is a full handshake; reading from it lets the client
    // process the host's post-handshake NewSessionTicket records.
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (mut tls, first) =
        connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::Session(mut session) = served.await.unwrap().unwrap() else {
        panic!("expected a session");
    };
    // The host writes once, so the client reads the post-handshake ticket
    // records it issued (a real viewer reads continuously).
    let mut buf = [0u8; 1];
    for _ in 0..20 {
        if tls.get_ref().1.tls13_tickets_received() > 0 {
            break;
        }
        session.stream.write_all(b"b").await.unwrap();
        tls.read_exact(&mut buf).await.unwrap();
    }
    assert_eq!(tls.get_ref().1.handshake_kind(), Some(HandshakeKind::Full));
    assert!(!first.resumed);
    assert!(!session.resumed);
    assert!(
        tls.get_ref().1.tls13_tickets_received() > 0,
        "the host issued resumption tickets"
    );
    assert_eq!(
        first.host_key.as_slice(),
        host_dev.runtime.identity().public_key()
    );
    assert_eq!(session.peer.name, "Laptop");
    drop((tls, session));

    // The relay blip killed both sockets; the next connection resumes.
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (tls, resumed) =
        connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::Session(session) = served.await.unwrap().unwrap() else {
        panic!("expected a session");
    };
    assert_eq!(
        tls.get_ref().1.handshake_kind(),
        Some(HandshakeKind::Resumed),
        "the viewer's second handshake resumes"
    );
    assert!(resumed.resumed);
    assert_eq!(
        session.stream.get_ref().1.handshake_kind(),
        Some(HandshakeKind::Resumed),
        "the host's second handshake resumes too"
    );
    assert!(session.resumed);
    assert_eq!(
        resumed.host_key.as_slice(),
        host_dev.runtime.identity().public_key(),
        "a resumed session still reports the same peer key"
    );
    assert_eq!(session.peer.name, "Laptop");
    assert_eq!(
        resumed.media_secret, session.media_secret,
        "the exporter still agrees after resumption"
    );
    assert_ne!(
        resumed.media_secret, first.media_secret,
        "a resumed session derives fresh media keys"
    );
}

#[tokio::test]
async fn server_tickets_persist_across_host_restart_and_resume() {
    use rustls::HandshakeKind;

    let dir = tempfile::tempdir().unwrap();
    let keystore = Arc::new(MemoryKeyStore::new());
    let host_runtime = Arc::new(
        DeviceRuntime::open(
            dir.path(),
            Arc::clone(&keystore) as Arc<dyn oyna_core::KeyStore>,
            "Study PC",
            Platform::Windows,
        )
        .unwrap(),
    );
    let host_person = Person::new(true);
    let host = Arc::new(HostAcceptor::new(
        Arc::clone(&host_runtime),
        None,
        Arc::clone(&host_person) as Arc<dyn PairingPrompt>,
    ));

    let viewer = dev("Laptop");
    let viewer_person = Person::new(true);
    host.open_pairing_offer();
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let _peer = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &*viewer_person,
    )
    .await
    .unwrap();
    served.await.unwrap().unwrap();

    // Connection 1: Full handshake, issue tickets
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (mut tls, first) =
        connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::Session(mut session) = served.await.unwrap().unwrap() else {
        panic!("expected a session");
    };
    let mut buf = [0u8; 1];
    for _ in 0..20 {
        if tls.get_ref().1.tls13_tickets_received() > 0 {
            break;
        }
        session.stream.write_all(b"b").await.unwrap();
        tls.read_exact(&mut buf).await.unwrap();
    }
    assert_eq!(tls.get_ref().1.handshake_kind(), Some(HandshakeKind::Full));
    assert!(!first.resumed);
    assert!(!session.resumed);
    drop((tls, session));

    // Persist tickets to disk before restart (sealed, never plaintext JSON)
    host_runtime.persist_tickets(dir.path()).unwrap();
    assert!(dir.path().join("tickets.sealed").exists());
    assert!(!dir.path().join("tickets.json").exists());
    drop(host);
    drop(host_runtime);

    // Re-open host runtime from disk; sealed file is consumed (single-use)
    let restarted_host_runtime =
        Arc::new(DeviceRuntime::open(dir.path(), keystore, "Study PC", Platform::Windows).unwrap());
    assert!(!dir.path().join("tickets.sealed").exists());
    assert!(restarted_host_runtime.resumption().server_tickets() > 0);
    let restarted_host = Arc::new(HostAcceptor::new(
        Arc::clone(&restarted_host_runtime),
        None,
        host_person as Arc<dyn PairingPrompt>,
    ));

    // Connection 2: Resumed handshake across restart!
    let (listener, address) = listen().await;
    let served = accept_one(&restarted_host, listener);
    let (tls, resumed) =
        connect_session(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::Session(session) = served.await.unwrap().unwrap() else {
        panic!("expected a session");
    };
    assert_eq!(
        tls.get_ref().1.handshake_kind(),
        Some(HandshakeKind::Resumed)
    );
    assert!(resumed.resumed);
    assert_eq!(
        session.stream.get_ref().1.handshake_kind(),
        Some(HandshakeKind::Resumed)
    );
    assert!(session.resumed);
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
async fn a_trusted_device_can_approve_one_off_access_for_a_headless_host() {
    use crate::ApprovalHub;
    use oyna_core::Permissions;

    let (host_dev, viewer, stranger) = (dev("Study PC"), dev("Laptop"), dev("Stranger"));
    let host = host_of(&host_dev, &Person::new(true));
    pair(&host, &host_dev, &viewer, &Person::new(true)).await;

    let hub = ApprovalHub::new(Arc::clone(host.runtime()));
    let mut requester = [0u8; 32];
    requester.copy_from_slice(stranger.runtime.identity().public_key());
    let request = hub
        .request(requester, "Stranger", Platform::Windows)
        .unwrap();
    let approval = viewer
        .runtime
        .approve_request(&request, Permissions::ALL_PERSONAL)
        .unwrap();
    hub.submit(&approval).unwrap();
    assert!(hub.wait(&request).await);
    assert!(trusts(&host_dev, &stranger));
}

#[tokio::test]
async fn a_stranger_can_request_a_one_off_session() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Stranger"));
    let host = host_of(&host_dev, &Person::new(false));
    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let (mut tls, secrets) =
        connect_once(TcpStream::connect(address).await.unwrap(), &viewer.runtime)
            .await
            .unwrap();
    let Accepted::OneOff(one) = served.await.unwrap().unwrap() else {
        panic!("expected a one-off session");
    };
    assert_eq!(one.peer_key, viewer.runtime.public_key());
    assert_eq!(one.media_secret, secrets.media_secret);
    assert_eq!(one.media_nonce, secrets.media_nonce);
    assert!(!trusts(&host_dev, &viewer));
    assert!(!trusts(&viewer, &host_dev));

    tls.write_all(b"ping").await.unwrap();
    let mut buffer = [0u8; 4];
    let mut stream = one.stream;
    stream.read_exact(&mut buffer).await.unwrap();
    assert_eq!(&buffer, b"ping");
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
async fn interactive_pairing_works_without_preopened_offer_while_keeping_ui_status_honest() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(true));
    assert!(!host.pairing_offer_open());

    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let peer = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &*Person::new(true),
    )
    .await
    .unwrap();
    assert_eq!(peer.name, "Study PC");
    assert_eq!(peer.platform, Platform::Windows);
    assert!(matches!(
        served.await.unwrap().unwrap(),
        Accepted::Paired(_)
    ));
    assert!(trusts(&host_dev, &viewer) && trusts(&viewer, &host_dev));
    // Interactive pairing must not falsely flip the manual/QR UI offer flag on.
    assert!(!host.pairing_offer_open());

    // Stored trust preserves the peer's platform.
    let viewer_key: [u8; 32] = viewer.runtime.identity().public_key().try_into().unwrap();
    let stored = host_dev
        .runtime
        .trust()
        .lock()
        .unwrap()
        .device(&viewer_key)
        .unwrap()
        .clone();
    assert_eq!(stored.platform, Platform::Windows);

    // Explicit open/close updates pairing_offer_open honestly.
    host.open_pairing_offer();
    assert!(host.pairing_offer_open());
    host.close_pairing_offer();
    assert!(!host.pairing_offer_open());
}

#[tokio::test]
async fn scan_pairing_still_needs_an_open_scan_offer() {
    let (host_dev, phone) = (dev("Study PC"), dev("Aziza's iPhone"));
    let host = host_of(&host_dev, &Person::new(true));

    let payload = oyna_core::ScanPayload {
        version: oyna_core::SCAN_PAYLOAD_VERSION,
        offer_id: [1; oyna_core::OFFER_ID_LEN],
        secret: oyna_core::ScanSecret([2; oyna_core::SECRET_LEN]),
        key_tag: oyna_core::compute_key_tag(
            &[2; oyna_core::SECRET_LEN],
            host_dev.runtime.identity().public_key().try_into().unwrap(),
        ),
        addresses: vec!["127.0.0.1:5901".into()],
    };

    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let result = pair_with_scan(
        TcpStream::connect(address).await.unwrap(),
        &phone.runtime,
        payload,
    )
    .await;
    assert!(result.is_err());
    assert!(matches!(
        served.await.unwrap().unwrap_err(),
        DeviceError::NoOffer
    ));
    assert!(!trusts(&host_dev, &phone));
}

#[tokio::test]
async fn a_shown_code_can_be_typed_on_the_other_device() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host_person = Person::with_answer(PairingAnswer::ShowOnly);
    let host = host_of(&host_dev, &host_person);
    host.open_pairing_offer();

    // Once the host's dialog has the code, the viewer types it.
    let typed = Arc::new(Mutex::new(None::<String>));
    let typed_for_poll = Arc::clone(&typed);
    let shown = Arc::clone(&host_person);
    tokio::spawn(async move {
        loop {
            if let Some(request) = shown.shown.lock().unwrap().first() {
                *typed_for_poll.lock().unwrap() = Some(request.digits.clone());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    });

    let (listener, address) = listen().await;
    let served = accept_one(&host, listener);
    let peer = pair_with(
        TcpStream::connect(address).await.unwrap(),
        &viewer.runtime,
        &Typist(Arc::clone(&typed)),
    )
    .await
    .unwrap();
    assert_eq!(peer.name, "Study PC");
    assert!(matches!(
        served.await.unwrap().unwrap(),
        Accepted::Paired(_)
    ));
    assert!(trusts(&host_dev, &viewer) && trusts(&viewer, &host_dev));
}

/// A PC whose person takes a moment to answer Windows Hello.
#[derive(Debug)]
struct SlowUnlock(MemoryKeyStore);

impl oyna_core::KeyStore for SlowUnlock {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.0.seal(plaintext)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.0.unseal(sealed)
    }

    fn authenticate(&self, reason: &str) -> Result<(), oyna_core::KeyStoreError> {
        std::thread::sleep(std::time::Duration::from_millis(500));
        self.0.authenticate(reason)
    }
}

#[tokio::test]
async fn pairing_waits_for_the_host_to_store_the_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(SlowUnlock(MemoryKeyStore::new()));
    let runtime = DeviceRuntime::open(dir.path(), keys, "PC", Platform::Windows).unwrap();
    let pc = Dev {
        runtime: Arc::new(runtime),
        _dir: dir,
    };
    let viewer = dev("Viewer");
    let host = host_of(&pc, &Person::new(true));
    host.open_pairing_offer();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    // A thread of its own, like a second computer: the unlock blocks it.
    let served = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = TcpListener::from_std(listener).unwrap();
                accept_one(&host, listener).await.unwrap()
            })
    });
    let stream = TcpStream::connect(address).await.unwrap();
    pair_with(stream, &viewer.runtime, &*Person::new(true))
        .await
        .unwrap();
    // The app opens a session at once, so the host must know this device now.
    assert!(trusts(&pc, &viewer));
    served.join().unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn scan_pairing_succeeds_even_if_the_host_never_closes() {
    let (pc, phone) = (dev("PC"), dev("Phone"));
    let host = host_of(&pc, &Person::new(true));
    let (listener, address) = listen().await;
    let payload = host
        .open_scan_offer(vec![address.to_string()], None)
        .unwrap();
    let client = TcpStream::connect(address).await.unwrap();
    let server = listener.accept().await.unwrap().0.into_std().unwrap();
    let held_open = server.try_clone().unwrap();
    let server = TcpStream::from_std(server).unwrap();
    let pairing = pair_with_scan(client, &phone.runtime, payload);
    tokio::pin!(pairing);
    // Spend most of the 150s pairing deadline before the host answers.
    // The subsequent 60s wait must still succeed outside that deadline.
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(120), &mut pairing)
            .await
            .is_err()
    );
    // Keep virtual time still while real socket I/O completes.
    let accepting = host.accept(server);
    tokio::pin!(accepting);
    loop {
        tokio::select! {
            result = &mut accepting => {
                result.unwrap();
                break;
            }
            _ = &mut pairing => panic!("returned before the host closed"),
            () = tokio::task::yield_now() => {}
        }
    }
    let start = tokio::time::Instant::now();
    assert_eq!(pairing.await.unwrap().name, "PC");
    assert_eq!(start.elapsed(), std::time::Duration::from_secs(60));
    drop(held_open);
}

#[tokio::test]
async fn scan_pairing_pairs_without_comparing_codes() {
    let (host_dev, phone) = (dev("Study PC"), dev("Aziza's iPhone"));
    let host_person = Person::new(true);
    let host = host_of(&host_dev, &host_person);

    let (listener, address) = listen().await;
    let payload = host
        .open_scan_offer(vec![address.to_string()], None)
        .unwrap();

    let served = accept_one(&host, listener);
    let peer = pair_with_scan(
        TcpStream::connect(address).await.unwrap(),
        &phone.runtime,
        payload,
    )
    .await
    .unwrap();

    assert_eq!(peer.name, "Study PC");
    assert!(matches!(
        served.await.unwrap().unwrap(),
        Accepted::Paired(_)
    ));
    assert!(trusts(&host_dev, &phone) && trusts(&phone, &host_dev));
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
        DeviceError::Offer(oyna_core::GateError::LockedOut { .. })
    ));
    let _ = LOCKOUT;
}

#[tokio::test]
async fn five_declined_attempts_without_preopened_offer_lock_pairing_out() {
    let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
    let host = host_of(&host_dev, &Person::new(false));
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
        DeviceError::Offer(oyna_core::GateError::LockedOut { .. })
    ));
}

// ---- old pinned-code clients ----

struct LegacyHost {
    dev: Dev,
    acceptor: Arc<HostAcceptor>,
    key: oyna_pairing::PairingKey,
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
    oyna_pairing::open_paired(TcpStream::connect(address).await.unwrap(), &host.key)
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

/// Plan 02 M2: the app trusts its login-window helper without a network
/// handshake; a revoked key cannot come back by reinstalling.
#[test]
fn a_local_sibling_is_trusted_without_a_handshake_and_a_revoked_one_stays_out() {
    let app = dev("Mac mini");
    let helper = dev("Login window");
    let mut key = [0u8; 32];
    key.copy_from_slice(helper.runtime.identity().public_key());

    let added = app
        .runtime
        .add_local_sibling(key, "Oyna at login window", Platform::MacOs)
        .expect("trusted without a handshake");
    assert!(matches!(added, oyna_core::DeviceEvent::Paired { .. }));
    assert!(trusts(&app, &helper));
    // The unlock ran: MemoryKeyStore counts it.
    assert_eq!(app.runtime.trust().lock().unwrap().devices().len(), 1);

    // A second install is idempotent, not an error.
    app.runtime
        .add_local_sibling(key, "Oyna at login window", Platform::MacOs)
        .expect("re-installing does not fail");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs();
    app.runtime
        .trust()
        .lock()
        .unwrap()
        .revoke(&key, app.runtime.identity(), now)
        .expect("revoked");
    assert!(!trusts(&app, &helper));

    let error = app
        .runtime
        .add_local_sibling(key, "Oyna at login window", Platform::MacOs)
        .expect_err("a revoked sibling cannot re-add itself");
    assert!(matches!(
        error,
        DeviceError::Trust(oyna_core::TrustError::Revoked)
    ));
}

/// Removing a device on the running host cuts it off: a Saved one is
/// dropped, one of My Devices is revoked, and neither is trusted after.
#[test]
fn forgetting_a_device_on_the_running_host_stops_trusting_it() {
    let host = dev("Mac mini");
    let phone = dev("Phone");
    let tablet = dev("Tablet");
    let key_of = |d: &Dev| {
        let mut key = [0u8; 32];
        key.copy_from_slice(d.runtime.identity().public_key());
        key
    };
    let (phone_key, tablet_key) = (key_of(&phone), key_of(&tablet));
    host.runtime
        .add_local_sibling(phone_key, "Phone", Platform::Ios)
        .unwrap();
    host.runtime
        .remember_one_off(tablet_key, "Tablet", Platform::Android)
        .unwrap();
    assert!(host.runtime.still_trusts(&phone_key));
    assert!(host.runtime.still_trusts(&tablet_key));

    assert!(host.runtime.forget(&phone_key).unwrap());
    assert!(host.runtime.forget(&tablet_key).unwrap());
    assert!(!host.runtime.still_trusts(&phone_key));
    assert!(!host.runtime.still_trusts(&tablet_key));
    assert!(!trusts(&host, &phone));
    assert!(!trusts(&host, &tablet));
    // The one from My Devices is revoked, so it cannot come back on its own.
    assert!(host.runtime.trust().lock().unwrap().is_revoked(&phone_key));
    // Forgetting a device that is not there is not an error.
    assert!(!host.runtime.forget(&phone_key).unwrap());
}

#[test]
fn a_remembered_visitor_can_look_and_control_but_not_share_clipboard_or_files() {
    let host = dev("Teacher laptop");
    let visitor_key = [7u8; 32];
    host.runtime
        .remember_one_off(visitor_key, "Guest", Platform::Unknown)
        .unwrap();
    let trust = host.runtime.trust().lock().unwrap();
    let stored = trust.device(&visitor_key).unwrap();
    assert_eq!(stored.kind, DeviceKind::Saved);
    assert!(stored.ask_each_time);
    assert!(trust.allows(&visitor_key, Permissions::VIEW));
    assert!(trust.allows(&visitor_key, Permissions::CONTROL));
    assert!(!trust.allows(&visitor_key, Permissions::CLIPBOARD));
    assert!(!trust.allows(&visitor_key, Permissions::FILES));
}

#[test]
fn a_remembered_visitor_cannot_sign_an_approval_or_introduction() {
    let host = dev("Study PC");
    let visitor = dev("Friend's laptop");
    let other = dev("Other device");
    let visitor_key = visitor.runtime.public_key();
    let host_key = host.runtime.public_key();
    let other_key = other.runtime.public_key();

    // Host remembers visitor (Saved). Visitor treats host & other as Personal
    // so it can produce signed introduction records targeting host.
    host.runtime
        .remember_one_off(visitor_key, "Friend's laptop", Platform::Windows)
        .unwrap();
    visitor
        .runtime
        .add_local_sibling(host_key, "Study PC", Platform::Windows)
        .unwrap();
    visitor
        .runtime
        .add_local_sibling(other_key, "Other device", Platform::Linux)
        .unwrap();

    let records = visitor.runtime.records_for(&host_key).unwrap();
    assert_eq!(records.len(), 1);
    let intro_err = host.runtime.apply_record(&records[0]).unwrap_err();
    assert!(matches!(
        intro_err,
        DeviceError::Trust(oyna_core::TrustError::NotTrusted)
    ));

    // A Saved device cannot approve a headless visitor request.
    let stranger_key = [99u8; 32];
    let req = host
        .runtime
        .request_approval(stranger_key, "Stranger", Platform::Windows)
        .unwrap();
    let approval = visitor
        .runtime
        .approve_request(&req, Permissions::VIEW)
        .unwrap();
    let approve_err = host.runtime.apply_approval(&approval).unwrap_err();
    assert!(matches!(
        approve_err,
        DeviceError::Trust(oyna_core::TrustError::NotTrusted)
    ));
}

#[tokio::test]
async fn pairing_tier_resolution_picks_minimum_choice() {
    for (host_tier, viewer_tier, expected_tier, expected_kind) in [
        (
            PairingTier::Mine,
            PairingTier::Saved,
            PairingTier::Saved,
            Some(DeviceKind::Saved),
        ),
        (
            PairingTier::Saved,
            PairingTier::Mine,
            PairingTier::Saved,
            Some(DeviceKind::Saved),
        ),
        (
            PairingTier::Mine,
            PairingTier::Mine,
            PairingTier::Mine,
            Some(DeviceKind::Personal),
        ),
        (
            PairingTier::Saved,
            PairingTier::Once,
            PairingTier::Once,
            None,
        ),
    ] {
        let (host_dev, viewer) = (dev("Study PC"), dev("Laptop"));
        let host = host_of(
            &host_dev,
            &Person::with_answer(PairingAnswer::Accept(host_tier)),
        );
        host.open_pairing_offer();
        let (listener, address) = listen().await;
        let served = accept_one(&host, listener);
        let (_, resolved) = pair_with_choice(
            TcpStream::connect(address).await.unwrap(),
            &viewer.runtime,
            &*Person::with_answer(PairingAnswer::Accept(viewer_tier)),
        )
        .await
        .unwrap();
        served.await.unwrap().unwrap();
        assert_eq!(resolved, expected_tier);

        let viewer_key = viewer.runtime.public_key();
        let host_key = host_dev.runtime.public_key();
        if let Some(kind) = expected_kind {
            assert_eq!(
                host_dev
                    .runtime
                    .trust()
                    .lock()
                    .unwrap()
                    .device(&viewer_key)
                    .unwrap()
                    .kind,
                kind
            );
            assert_eq!(
                viewer
                    .runtime
                    .trust()
                    .lock()
                    .unwrap()
                    .device(&host_key)
                    .unwrap()
                    .kind,
                kind
            );
        } else {
            assert!(host_dev.runtime.is_once(&viewer_key));
            assert!(viewer.runtime.is_once(&host_key));
        }
    }
}

#[test]
fn device_name_persists_across_reopen_and_overrides_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let keystore: Arc<dyn oyna_core::KeyStore> = Arc::new(MemoryKeyStore::new());
    let runtime = DeviceRuntime::open(
        dir.path(),
        Arc::clone(&keystore),
        "Guessed PC",
        Platform::Windows,
    )
    .unwrap();
    assert!(!runtime.has_chosen_name());
    assert_eq!(runtime.device_name(), "Guessed PC");
    assert!(runtime.sign_name_update().unwrap().is_none());

    runtime.set_device_name("Ali's Desktop").unwrap();
    assert!(runtime.has_chosen_name());
    assert_eq!(runtime.device_name(), "Ali's Desktop");
    assert!(runtime.sign_name_update().unwrap().is_some());
    drop(runtime);

    let reopened =
        DeviceRuntime::open(dir.path(), keystore, "Different Guess", Platform::Windows).unwrap();
    assert!(reopened.has_chosen_name());
    assert_eq!(reopened.device_name(), "Ali's Desktop");
}

/// A keystore whose unlock blocks until the test releases it, standing in for
/// Windows Hello or Touch ID: the person may take as long as they like.
#[derive(Debug)]
struct SlowKeyStore {
    inner: MemoryKeyStore,
    entered: std::sync::mpsc::Sender<()>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl oyna_core::KeyStore for SlowKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.inner.seal(plaintext)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
        self.inner.unseal(sealed)
    }

    fn authenticate(&self, _reason: &str) -> Result<(), oyna_core::KeyStoreError> {
        let _ = self.entered.send(());
        self.release
            .lock()
            .unwrap()
            .recv()
            .map_err(|_| oyna_core::KeyStoreError::Denied)
    }
}

/// Regression, Mac to Windows rig 2026-11-09: adding a device unlocked while
/// holding the trust lock, so while the person looked at the Windows Hello
/// prompt every other connection hung in its handshake ("the host did not
/// answer the handshake").
#[test]
fn an_unlock_prompt_does_not_hold_the_trust_lock() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let runtime = Arc::new(
        DeviceRuntime::open(
            dir.path(),
            Arc::new(SlowKeyStore {
                inner: MemoryKeyStore::new(),
                entered: entered_tx,
                release: Mutex::new(release_rx),
            }),
            "Host",
            Platform::Windows,
        )
        .unwrap(),
    );
    let worker = {
        let runtime = Arc::clone(&runtime);
        std::thread::spawn(move || runtime.remember_one_off([9u8; 32], "Guest", Platform::Unknown))
    };
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the unlock should have started");
    // The prompt is still open. Another session's handshake must still get the
    // trust store.
    let (tx, rx) = mpsc::channel();
    {
        let runtime = Arc::clone(&runtime);
        std::thread::spawn(move || {
            let _ = runtime.trust().lock().map(|_| tx.send(()));
        });
    }
    let got_lock = rx.recv_timeout(Duration::from_secs(2)).is_ok();
    release_tx.send(()).unwrap();
    worker.join().unwrap().unwrap();
    assert!(
        got_lock,
        "the trust store stayed locked while the prompt was open"
    );
}

/// An iPhone that shares its screen can't ask while another app is in front.
/// That is not a no, so it can still ask later; a real no is remembered.
#[test]
fn only_a_no_stops_introductions() {
    #[derive(Debug)]
    struct Unlock(MemoryKeyStore, Mutex<Option<oyna_core::KeyStoreError>>);
    impl oyna_core::KeyStore for Unlock {
        fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
            self.0.seal(plaintext)
        }
        fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, oyna_core::KeyStoreError> {
            self.0.unseal(sealed)
        }
        fn authenticate(&self, _reason: &str) -> Result<(), oyna_core::KeyStoreError> {
            self.1.lock().unwrap().take().map_or(Ok(()), Err)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(Unlock(MemoryKeyStore::new(), Mutex::new(None)));
    let store = Arc::clone(&keys) as Arc<dyn oyna_core::KeyStore>;
    let phone = DeviceRuntime::open(dir.path(), store, "iPhone", Platform::Ios).unwrap();
    let key_of = |dev: &Dev| <[u8; 32]>::try_from(dev.runtime.identity().public_key()).unwrap();
    let (mac, pad) = (key_of(&dev("Mac")), key_of(&dev("iPad")));
    phone
        .add_local_sibling(mac, "Mac", Platform::MacOs)
        .unwrap();
    phone.add_local_sibling(pad, "iPad", Platform::Ios).unwrap();

    let nobody = oyna_core::KeyStoreError::Unavailable("no window".to_owned());
    *keys.1.lock().unwrap() = Some(nobody);
    assert!(phone.records_for(&mac).is_err());
    assert_eq!(phone.records_for(&mac).unwrap().len(), 1);

    *keys.1.lock().unwrap() = Some(oyna_core::KeyStoreError::Denied);
    assert!(phone.records_for(&pad).is_err());
    assert_eq!(phone.records_for(&pad).unwrap().len(), 0);
}
