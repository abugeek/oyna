//! The iPhone's sharing engine against the real viewer: who gets in, and that
//! the pictures arrive, also from a still screen and after a turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{DeviceId, KeyStore, PairedPeer, PairingTier, Platform};
use oyna_device::DeviceRuntime;
use oyna_phone_host_ffi::{PhoneHost, PhoneHostError, PhonePlatform, WantedStream};
use oyna_viewer::{AccessUnit, Auth, ConnectRequest, SessionSink, ViewerRuntime};

const KEYFRAME: [u8; 23] = [
    0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80, 0, 0, 0, 1, 0x65, 0x88,
    0x84,
];

struct Phone {
    keys: Arc<MemoryKeyStore>,
    invites: AtomicBool,
    watching: Mutex<Vec<String>>,
    ready: tokio::sync::Notify,
}

impl PhonePlatform for Phone {
    fn seal(&self, plaintext: Vec<u8>) -> Option<Vec<u8>> {
        self.keys.seal(&plaintext).ok()
    }
    fn unseal(&self, sealed: Vec<u8>) -> Option<Vec<u8>> {
        self.keys.unseal(&sealed).ok()
    }
    fn advertise(&self, _name: String, _port: u16, txt: Vec<u8>) {
        assert!(String::from_utf8_lossy(&txt).contains("rid="));
    }
    fn is_invited(&self, _public_key: Vec<u8>) -> bool {
        self.invites.load(Ordering::Relaxed)
    }
    fn stream_ready(&self) {
        self.ready.notify_one();
    }
    fn watched_by(&self, names: Vec<String>) {
        *self.watching.lock().unwrap() = names;
    }
}

fn peer(runtime: &DeviceRuntime, name: &str) -> PairedPeer {
    let public_key = <[u8; 32]>::try_from(runtime.identity().public_key()).unwrap();
    PairedPeer {
        public_key,
        device_id: DeviceId::from_public_key(&public_key),
        name: name.to_owned(),
        platform: Platform::MacOs,
    }
}

struct Setup {
    phone: Arc<Phone>,
    phone_dir: tempfile::TempDir,
    mac: Arc<DeviceRuntime>,
    _mac_dir: tempfile::TempDir,
    port: u16,
}

/// A phone and a Mac; `tier` is how the phone knows the Mac, if at all.
fn setup(tier: Option<PairingTier>) -> Setup {
    let (phone_dir, mac_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = Arc::new(MemoryKeyStore::new());
    let open = |dir: &Path, keys: Arc<MemoryKeyStore>, name: &str| {
        DeviceRuntime::open(dir, keys, name, Platform::Ios).unwrap()
    };
    let app = open(phone_dir.path(), Arc::clone(&keys), "My iPhone");
    let mac = open(mac_dir.path(), Arc::new(MemoryKeyStore::new()), "My Mac");
    let (app_peer, mac_peer) = (peer(&app, "My iPhone"), peer(&mac, "My Mac"));
    mac.add_local_sibling(app_peer.public_key, "My iPhone", Platform::Ios)
        .unwrap();
    match tier {
        Some(PairingTier::Mine) => {
            app.add_local_sibling(mac_peer.public_key, "My Mac", Platform::MacOs)
                .unwrap();
        }
        Some(_) => {
            app.remember_one_off(mac_peer.public_key, "My Mac", Platform::MacOs)
                .unwrap();
        }
        None => {}
    }
    Setup {
        phone: Arc::new(Phone {
            keys,
            invites: AtomicBool::new(false),
            watching: Mutex::default(),
            ready: tokio::sync::Notify::new(),
        }),
        phone_dir,
        mac: Arc::new(mac),
        _mac_dir: mac_dir,
        port: TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port(),
    }
}

impl Setup {
    async fn share(&self) -> Result<Arc<PhoneHost>, PhoneHostError> {
        let phone = Arc::clone(&self.phone) as Arc<dyn PhonePlatform>;
        let dir = self.phone_dir.path().to_string_lossy().into_owned();
        let log = format!("{dir}/share.log");
        let port = self.port;
        tokio::task::spawn_blocking(move || {
            PhoneHost::start(phone, dir, log, port, 1080, 2340, 1_000_000)
        })
        .await
        .unwrap()
    }

    async fn watch(&self, seen: &Arc<Seen>) -> Result<oyna_viewer::SessionHandle, String> {
        let mut request = ConnectRequest::new("127.0.0.1", self.port);
        request.auth = Auth::Device;
        (request.width, request.height, request.fps) = (540, 1170, 30);
        let connecting = ViewerRuntime::with_device(Arc::clone(&self.mac));
        let sink = Arc::clone(seen) as Arc<dyn SessionSink>;
        tokio::time::timeout(Duration::from_secs(20), connecting.connect(&request, sink))
            .await
            .expect("an answer")
            .map_err(|error| error.to_string())
    }
}

#[derive(Default)]
struct Seen(Mutex<Vec<(bool, Vec<u8>)>>);

impl SessionSink for Seen {
    fn on_video(&self, frame: AccessUnit<'_>) {
        self.0
            .lock()
            .unwrap()
            .push((frame.keyframe, frame.data.to_vec()));
    }
}

async fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "waited too long for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn due(wanted: Vec<WantedStream>) -> Option<WantedStream> {
    wanted.into_iter().find(|stream| stream.encode)
}

#[tokio::test(flavor = "multi_thread")]
async fn my_mac_sees_a_still_screen_and_only_what_changes_after_it() {
    let setup = setup(Some(PairingTier::Mine));
    let host = setup.share().await.unwrap();
    let seen = Arc::new(Seen::default());
    let session = setup.watch(&seen).await.unwrap();
    assert!(session.info().encrypted);
    assert_eq!((session.info().width, session.info().height), (540, 1170));

    // Nothing moves on the phone, and the Mac still gets a first picture.
    let mut now = 2_000_000;
    tokio::time::timeout(Duration::from_secs(5), setup.phone.ready.notified())
        .await
        .expect("prompt for the first picture");
    let first = due(host.wanted(now, false)).expect("first picture ready without a timer tick");
    assert!(first.keyframe);
    assert_eq!((first.width, first.height, first.fps), (540, 1170, 30));
    host.encoded(first.id, KEYFRAME.to_vec(), true, now);
    until("a picture on the Mac", || {
        let seen = seen.0.lock().unwrap();
        seen.contains(&(true, KEYFRAME.to_vec())).then_some(())
    })
    .await;
    assert_eq!(*setup.phone.watching.lock().unwrap(), ["My Mac"]);

    // At 30 a second, a picture 5 ms later waits, but it is not forgotten.
    now += 1_000_000;
    until("a quiet moment", || {
        now += 100_000;
        host.wanted(now, false)
            .iter()
            .all(|s| !s.encode)
            .then_some(())
    })
    .await;
    now += 100_000;
    assert!(due(host.wanted(now, true)).is_some());
    assert_eq!(due(host.wanted(now + 5_000, true)), None);
    assert!(due(host.wanted(now + 40_000, false)).is_some());

    // A lost picture starts the stream afresh.
    host.lost(first.id);
    assert!(due(host.wanted(now + 41_000, false)).unwrap().keyframe);

    session.close();
    until("the Mac to be gone", || {
        (host.wanted(now, false).is_empty() && setup.phone.watching.lock().unwrap().is_empty())
            .then_some(())
    })
    .await;
    tokio::task::spawn_blocking(move || host.stop())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_sees_nothing() {
    let setup = setup(None);
    let host = setup.share().await.unwrap();
    assert!(setup.watch(&Arc::default()).await.is_err());
    assert_eq!(host.wanted(2_000_000, true), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_asks_each_time_needs_an_invitation() {
    let setup = setup(Some(PairingTier::Saved));
    let _host = setup.share().await.unwrap();
    assert!(setup.watch(&Arc::default()).await.is_err());
    setup.phone.invites.store(true, Ordering::Relaxed);
    setup.watch(&Arc::default()).await.unwrap().close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_port_is_an_error_and_not_a_wait() {
    let setup = setup(Some(PairingTier::Mine));
    let _taken = TcpListener::bind(("0.0.0.0", setup.port)).unwrap();
    assert!(matches!(
        setup.share().await,
        Err(PhoneHostError::Engine(_))
    ));
}
