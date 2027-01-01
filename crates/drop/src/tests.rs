//! Two devices on this machine, over real TLS connections.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{
    DeviceId, DeviceKind, FeatureSwitches, Identity, PairedPeer, PeerVerification, Platform,
    TrustStore, client_config, drop_server_name,
};
use oyna_protocol::files::codec::{FileData, FileOffer, OfferedFile};
use oyna_protocol::{
    DROP_GRID_LEN, FileReply, PacketType, ReplyStatus, TYPE_FILE_DATA, TYPE_FILE_OFFER,
    TYPE_FILE_REPLY, packet,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::*;

const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];

/// What a sink left behind.
#[derive(Default)]
struct Disk {
    saved: BTreeMap<String, Vec<u8>>,
    partial: Option<(String, Vec<u8>)>,
    full: bool,
}

struct DiskSink(Arc<Mutex<Disk>>);

impl FileSink for DiskSink {
    fn begin(&mut self, _transfer: u32, _index: u16, name: &str) -> Result<(), SinkError> {
        self.0.lock().unwrap().partial = Some((name.to_owned(), Vec::new()));
        Ok(())
    }
    fn write(&mut self, _index: u16, bytes: &[u8]) -> Result<(), SinkError> {
        let mut disk = self.0.lock().unwrap();
        if disk.full {
            return Err(SinkError::NoSpace);
        }
        disk.partial.as_mut().unwrap().1.extend_from_slice(bytes);
        Ok(())
    }
    fn finish(&mut self, _index: u16, _size: u64) -> Result<String, SinkError> {
        let mut disk = self.0.lock().unwrap();
        let (name, bytes) = disk.partial.take().unwrap();
        disk.saved.insert(name.clone(), bytes);
        Ok(name)
    }
    fn abort(&mut self) {
        self.0.lock().unwrap().partial = None;
    }
}

struct App {
    disk: Arc<Mutex<Disk>>,
    events: mpsc::Sender<(u64, ReceiveEvent)>,
}

impl DropApp for App {
    fn open_sink(&self) -> Result<Box<dyn FileSink>, String> {
        Ok(Box::new(DiskSink(Arc::clone(&self.disk))))
    }
    fn on_event(&self, id: u64, event: ReceiveEvent) {
        // A test that has seen enough may have let go of the channel.
        self.events.try_send((id, event)).ok();
    }
}

struct Dev {
    device: DropDevice,
    dir: tempfile::TempDir,
}

impl Dev {
    fn new(name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeyStore::new());
        let identity = Identity::load_or_create(&*keys, dir.path()).unwrap();
        let trust = TrustStore::load_or_create(&identity, keys, dir.path()).unwrap();
        Self {
            device: DropDevice {
                identity: Arc::new(identity),
                trust: Arc::new(Mutex::new(trust)),
                name: name.to_owned(),
            },
            dir,
        }
    }

    fn key(&self) -> Key {
        self.device.identity.public_key().try_into().unwrap()
    }

    fn trust(&self) -> std::sync::MutexGuard<'_, TrustStore> {
        self.device.trust.lock().unwrap()
    }

    fn as_peer(&self) -> PairedPeer {
        PairedPeer {
            public_key: self.key(),
            device_id: DeviceId::from_public_key(&self.key()),
            name: self.device.name.clone(),
            platform: Platform::Ios,
        }
    }

    fn trusts(&self, other: &Self, kind: DeviceKind) {
        self.trust()
            .add_paired_without_prompt(&other.as_peer(), Platform::Ios, kind, 1)
            .unwrap();
    }
}

#[test]
fn drop_and_snapshot_policy() {
    use Access::{Ask, Auto, Never};
    use DeviceKind::{Personal, Saved};

    let peer = Dev::new("Sender");
    let key = peer.key();
    for (kind, enabled, lan, relay, snapshots) in [
        (None, false, Ask, Never, false),
        (Some(Saved), true, Ask, Never, false),
        (Some(Saved), false, Never, Never, false),
        (Some(Personal), true, Auto, Auto, true),
        (Some(Personal), false, Auto, Auto, false),
    ] {
        let dev = Dev::new("Receiver");
        if let Some(kind) = kind {
            dev.trusts(&peer, kind);
            let mut switches = FeatureSwitches::default_for(kind);
            switches.set(FeatureSwitches::DROP, enabled);
            dev.trust().set_feature_switches(&key, switches).unwrap();
        } else {
            assert!(dev.device.standing(&key, false).is_err());
        }
        let standing = dev.device.standing(&key, kind.is_none()).unwrap();
        assert_eq!(standing.access(Feature::Drop, Reach::Lan), lan);
        assert_eq!(standing.access(Feature::Drop, Reach::Relay), relay);

        let service = DropService::new(
            dev.device.clone(),
            Arc::new(App {
                disk: Arc::default(),
                events: mpsc::channel(1).0,
            }),
        );
        service.set_receiving(Receiving::Known);
        assert_eq!(
            service.publish_shared(key, 6, "", vec![]).is_ok(),
            snapshots,
            "{kind:?}, Drop enabled: {enabled}"
        );
    }
}

/// A receiving device and everything it was told and saved.
struct Receiver {
    dev: Dev,
    service: Arc<DropService>,
    address: SocketAddr,
    events: mpsc::Receiver<(u64, ReceiveEvent)>,
    disk: Arc<Mutex<Disk>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Receiver {
    async fn start(receiving: Receiving) -> Self {
        let dev = Dev::new("Honor");
        let (sender, events) = mpsc::channel(1024);
        let disk = Arc::new(Mutex::new(Disk::default()));
        let service = DropService::new(
            dev.device.clone(),
            Arc::new(App {
                disk: Arc::clone(&disk),
                events: sender,
            }),
        );
        service.set_receiving(receiving);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(Arc::clone(&service).listen(listener));
        Self {
            dev,
            service,
            address,
            events,
            disk,
            task,
        }
    }

    async fn event(&mut self) -> (u64, ReceiveEvent) {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("an event in time")
            .unwrap()
    }

    /// Skips drawing and progress until the Drop is over.
    async fn end(&mut self) -> ReceiveEvent {
        loop {
            let (_, event) = self.event().await;
            if matches!(event, ReceiveEvent::Saved(_) | ReceiveEvent::Ended(_)) {
                return event;
            }
        }
    }

    async fn asked(&mut self) -> u64 {
        loop {
            if let (id, ReceiveEvent::Offer { ask: true, .. }) = self.event().await {
                return id;
            }
        }
    }

    fn assert_nothing_kept(&self) {
        let disk = self.disk.lock().unwrap();
        assert!(disk.saved.is_empty());
        assert!(disk.partial.is_none(), "a partial file was left behind");
    }
}

fn file(name: &str, bytes: &[u8]) -> DropSource {
    DropSource {
        name: name.to_owned(),
        size: bytes.len() as u64,
        bytes: Box::new(Cursor::new(bytes.to_vec())),
    }
}

fn photo_here(grid: bool) -> SendCommand {
    SendCommand::Near(DropNear::Here {
        kind: DropKind::Photos,
        count: 1,
        grid: grid.then(|| vec![1; DROP_GRID_LEN]),
    })
}

struct Sending {
    commands: mpsc::Sender<SendCommand>,
    events: mpsc::Receiver<SendEvent>,
    result: JoinHandle<Result<u16, SendError>>,
}

fn start_send(from: &Dev, address: SocketAddr, target: DropTarget) -> Sending {
    let (commands, receiver) = mpsc::channel(64);
    let (sender, events) = mpsc::channel(1024);
    let device = from.device.clone();
    let result = tokio::spawn(async move {
        send(&device, address, target, receiver, |event| {
            sender.try_send(event).ok();
        })
        .await
    });
    Sending {
        commands,
        events,
        result,
    }
}

async fn send_files(
    from: &Dev,
    address: SocketAddr,
    target: DropTarget,
    files: Vec<DropSource>,
) -> Result<u16, SendError> {
    let sending = start_send(from, address, target);
    sending.commands.send(SendCommand::Files(files)).await.ok();
    sending.result.await.unwrap()
}

/// A sender that follows no rules.
struct Raw(TlsStream<TcpStream>);

impl Raw {
    async fn connect(from: &Dev, address: SocketAddr, nearby: bool) -> std::io::Result<Self> {
        let config =
            client_config(&from.device.identity, PeerVerification::AnyKeyForPairing).unwrap();
        let stream = TcpStream::connect(address).await?;
        let tls = TlsConnector::from(config)
            .connect(drop_server_name(nearby), stream)
            .await?;
        let mut raw = Self(tls);
        let hello = from
            .device
            .hello(0, nearby, &from.device.name)
            .expect("hello");
        raw.0.write_all(&hello).await?;
        raw.0.flush().await?;
        raw.read().await?;
        Ok(raw)
    }

    async fn write(&mut self, kind: PacketType, payload: &[u8]) {
        let frame = packet(kind.wire_id(), 0, payload);
        self.0.write_all(&frame).await.unwrap();
        self.0.flush().await.unwrap();
    }

    async fn read(&mut self) -> std::io::Result<(u8, Vec<u8>)> {
        let mut header = [0; 16];
        self.0.read_exact(&mut header).await?;
        let header = oyna_protocol::decode_header(&header).unwrap();
        let mut payload = vec![0; header.payload_len as usize];
        self.0.read_exact(&mut payload).await?;
        Ok((header.raw_type, payload))
    }

    /// The receiver hung up instead of answering.
    async fn assert_closed(mut self) {
        let read = tokio::time::timeout(Duration::from_secs(5), self.read())
            .await
            .expect("the connection closes at once");
        assert!(read.is_err(), "answered with {read:?}");
    }
}

fn offer(id: u32, name: &str, size: u64) -> Vec<u8> {
    FileOffer {
        transfer_id: id,
        file_count: 1,
        total_bytes: size,
        files: vec![OfferedFile {
            size,
            name: name.to_owned(),
        }],
    }
    .encode()
    .unwrap()
}

/// Two devices that hold each other as `kind`.
async fn pair(kind: DeviceKind) -> (Dev, Receiver) {
    let sender = Dev::new("iPhone");
    let receiver = Receiver::start(Receiving::Known).await;
    sender.trusts(&receiver.dev, kind);
    receiver.dev.trusts(&sender, kind);
    (sender, receiver)
}

// ---- who may send ----

#[tokio::test]
async fn my_devices_send_without_asking_and_learn_each_others_keys() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let big: Vec<u8> = (0..3_000_000u32).map(|i| i.to_le_bytes()[0]).collect();

    let mut sending = start_send(&sender, receiver.address, target);
    for command in [
        photo_here(true),
        SendCommand::Motion(DropMotion {
            through: 1,
            offset: 2,
            speed: 3,
        }),
        SendCommand::Preview(JPEG.to_vec()),
        SendCommand::Files(vec![file("a.jpg", &big), file("empty.txt", b"")]),
    ] {
        sending.commands.send(command).await.unwrap();
    }

    // Everything before the offer arrives before the offer, in order.
    let (_, event) = receiver.event().await;
    let ReceiveEvent::Near { peer, near } = event else {
        panic!("{event:?}");
    };
    assert_eq!(peer.key, sender.key());
    assert_eq!(peer.name, "iPhone");
    assert_eq!(peer.kind, Some(DeviceKind::Personal));
    assert!(matches!(near, DropNear::Here { grid: Some(_), .. }));
    assert!(matches!(receiver.event().await.1, ReceiveEvent::Motion(_)));
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Preview(JPEG.to_vec())
    );
    assert!(matches!(
        receiver.event().await.1,
        ReceiveEvent::Offer { ask: false, .. }
    ));
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Saved(vec!["a.jpg".into(), "empty.txt".into()])
    );
    assert_eq!(sending.result.await.unwrap().unwrap(), 2);
    assert!(matches!(
        sending.events.recv().await,
        Some(SendEvent::Connected(_))
    ));
    assert_eq!(sending.events.recv().await, Some(SendEvent::Accepted));
    // Not `assert_eq!`: it would print megabytes.
    let same = receiver.disk.lock().unwrap().saved["a.jpg"] == big;
    assert!(same);

    // Each now recognises the other's rotating id.
    let own = |dev: &Dev| *dev.device.identity.advertising_key().as_bytes();
    assert_eq!(
        sender.trust().advertising_key_for(&receiver.dev.key()),
        Some(own(&receiver.dev))
    );
    assert_eq!(
        receiver.dev.trust().advertising_key_for(&sender.key()),
        Some(own(&sender))
    );
}

#[tokio::test]
async fn a_saved_device_asks_first_and_its_preview_waits_for_the_yes() {
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let sending = start_send(&sender, receiver.address, target);
    for command in [
        SendCommand::Preview(JPEG.to_vec()),
        SendCommand::Files(vec![file("run.exe", b"MZ")]),
    ] {
        sending.commands.send(command).await.unwrap();
    }
    // The offer comes first even though the preview was given first.
    let (id, event) = receiver.event().await;
    let ReceiveEvent::Offer { items, ask, .. } = event else {
        panic!("{event:?}");
    };
    assert!(ask);
    assert!(items[0].risk.is_some(), "a program keeps its warning");
    receiver.assert_nothing_kept();

    receiver.service.answer(id, true);
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Preview(JPEG.to_vec())
    );
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Saved(vec!["run.exe".into()])
    );
    assert_eq!(sending.result.await.unwrap().unwrap(), 1);
}

#[tokio::test]
async fn a_saved_device_with_drop_off_is_told_so_and_never_shown() {
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    receiver
        .dev
        .trust()
        .set_feature_switches(&sender.key(), FeatureSwitches::NONE)
        .unwrap();
    let target = DropTarget::Trusted(receiver.dev.key());
    let sending = start_send(&sender, receiver.address, target);
    sending.commands.send(photo_here(true)).await.unwrap();
    sending
        .commands
        .send(SendCommand::Files(vec![file("a.txt", b"a")]))
        .await
        .unwrap();
    let result = sending.result.await.unwrap();
    assert!(matches!(result, Err(SendError::NotAllowed)), "{result:?}");
    assert!(receiver.events.try_recv().is_err());
    receiver.assert_nothing_kept();

    // The nearby name is no way around the switch.
    receiver.service.set_receiving(Receiving::Everyone);
    let result = send_files(
        &sender,
        receiver.address,
        DropTarget::Nearby,
        vec![file("a.txt", b"a")],
    )
    .await;
    assert!(matches!(result, Err(SendError::NotAllowed)), "{result:?}");
    assert!(receiver.events.try_recv().is_err());
}

#[tokio::test]
async fn a_stranger_is_refused_unless_the_window_is_open_and_then_asks() {
    let sender = Dev::new("Aziz’s iPhone");
    let mut receiver = Receiver::start(Receiving::Known).await;
    // Pretend to trust the receiver, so only the receiver can refuse.
    sender.trusts(&receiver.dev, DeviceKind::Personal);
    let known = DropTarget::Trusted(receiver.dev.key());
    for target in [known, DropTarget::Nearby] {
        let result = send_files(&sender, receiver.address, target, vec![file("a.txt", b"a")]).await;
        assert!(
            matches!(result, Err(SendError::Connection(_))),
            "{result:?}"
        );
    }

    receiver.service.set_receiving(Receiving::Everyone);
    // The window opens the other name only.
    let result = send_files(&sender, receiver.address, known, vec![file("a.txt", b"a")]).await;
    assert!(
        matches!(result, Err(SendError::Connection(_))),
        "{result:?}"
    );
    assert!(receiver.events.try_recv().is_err());

    let mut sending = start_send(&sender, receiver.address, DropTarget::Nearby);
    for command in [
        photo_here(true),
        SendCommand::Preview(JPEG.to_vec()),
        SendCommand::Files(vec![file("a.jpg", b"abc")]),
    ] {
        sending.commands.send(command).await.unwrap();
    }
    // The sender dropped the colours itself.
    let (_, event) = receiver.event().await;
    let ReceiveEvent::Near { peer, near } = event else {
        panic!("{event:?}");
    };
    assert_eq!((peer.name.as_str(), peer.kind), ("Aziz’s iPhone", None));
    assert!(matches!(near, DropNear::Here { grid: None, .. }));
    let id = receiver.asked().await;
    receiver.service.answer(id, true);
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Saved(vec!["a.jpg".into()])
    );
    assert_eq!(sending.result.await.unwrap().unwrap(), 1);
    let Some(SendEvent::Connected(peer)) = sending.events.recv().await else {
        panic!("not connected");
    };
    assert_eq!(peer.name, "Honor");
    // A stranger leaves no key behind.
    assert!(receiver.dev.trust().device(&sender.key()).is_none());
}

#[tokio::test]
async fn a_just_this_once_device_is_a_stranger() {
    let sender = Dev::new("Guest");
    let mut receiver = Receiver::start(Receiving::Known).await;
    sender.trusts(&receiver.dev, DeviceKind::Saved);
    receiver
        .dev
        .trust()
        .add_once(&sender.as_peer(), Platform::Ios, 1, Duration::from_mins(10))
        .unwrap();
    assert!(receiver.dev.trust().is_trusted_peer(&sender.key()));
    let target = DropTarget::Trusted(receiver.dev.key());
    let result = send_files(&sender, receiver.address, target, vec![file("a", b"a")]).await;
    assert!(
        matches!(result, Err(SendError::Connection(_))),
        "{result:?}"
    );
    assert!(receiver.events.try_recv().is_err());

    receiver.service.set_receiving(Receiving::Everyone);
    let sending = start_send(&sender, receiver.address, DropTarget::Nearby);
    let files = SendCommand::Files(vec![file("a", b"a")]);
    sending.commands.send(files).await.unwrap();
    let id = receiver.asked().await;
    receiver.service.answer(id, false);
    let result = sending.result.await.unwrap();
    assert!(matches!(result, Err(SendError::Declined)), "{result:?}");
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Ended(ReceiveEnd::Declined)
    );
}

#[tokio::test]
async fn my_own_device_still_asks_on_the_nearby_name() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    receiver.service.set_receiving(Receiving::Everyone);
    let sending = start_send(&sender, receiver.address, DropTarget::Nearby);
    let files = SendCommand::Files(vec![file("a", b"a")]);
    sending.commands.send(files).await.unwrap();
    let id = receiver.asked().await;
    receiver.service.cancel(id);
    assert!(sending.result.await.unwrap().is_err());
}

#[tokio::test]
async fn off_refuses_everyone() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    receiver.service.set_receiving(Receiving::Off);
    for target in [DropTarget::Trusted(receiver.dev.key()), DropTarget::Nearby] {
        let result = send_files(&sender, receiver.address, target, vec![file("a", b"a")]).await;
        assert!(
            matches!(result, Err(SendError::Connection(_))),
            "{result:?}"
        );
    }
    assert!(receiver.events.try_recv().is_err());
}

#[tokio::test]
async fn a_removed_device_is_refused_next_time_and_while_it_is_connected() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let result = send_files(&sender, receiver.address, target, vec![file("a", b"a")]).await;
    assert_eq!(result.unwrap(), 1);
    receiver.end().await;

    let mut connected = start_send(&sender, receiver.address, target);
    connected.events.recv().await.unwrap();
    receiver
        .dev
        .trust()
        .revoke(&sender.key(), &receiver.dev.device.identity, 2)
        .unwrap();

    let files = SendCommand::Files(vec![file("b", b"b")]);
    connected.commands.send(files).await.unwrap();
    let result = connected.result.await.unwrap();
    assert!(matches!(result, Err(SendError::NotAllowed)), "{result:?}");
    receiver.service.set_receiving(Receiving::Everyone);
    for target in [target, DropTarget::Nearby] {
        let result = send_files(&sender, receiver.address, target, vec![file("c", b"c")]).await;
        assert!(
            matches!(result, Err(SendError::Connection(_))),
            "{result:?}"
        );
    }
    assert_eq!(receiver.disk.lock().unwrap().saved.len(), 1);
}

#[tokio::test]
async fn the_sender_refuses_a_device_it_did_not_pick() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    let other = Dev::new("Mac");
    sender.trusts(&other, DeviceKind::Personal);
    let target = DropTarget::Trusted(other.key());
    let result = send_files(&sender, receiver.address, target, vec![file("a", b"a")]).await;
    assert!(
        matches!(result, Err(SendError::Connection(DropError::WrongDevice))),
        "{result:?}"
    );
    receiver.assert_nothing_kept();
}

#[tokio::test]
async fn meeting_teaches_both_devices_their_ids_and_shows_nothing() {
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    let peer = meet(&sender.device, receiver.address).await.unwrap();
    assert_eq!(peer.key, receiver.dev.key());
    let keys = |dev: &Dev, other: &Dev| dev.trust().advertising_key_for(&other.key()).is_some();
    assert!(keys(&sender, &receiver.dev) && keys(&receiver.dev, &sender));
    let stranger = Dev::new("Stranger");
    assert!(meet(&stranger.device, receiver.address).await.is_err());
    assert!(receiver.events.try_recv().is_err());
}

// ---- limits ----

#[tokio::test]
async fn five_declines_block_a_nearby_device_until_the_window_is_opened_again() {
    let sender = Dev::new("Pest");
    let mut receiver = Receiver::start(Receiving::Everyone).await;
    let mut early = start_send(&sender, receiver.address, DropTarget::Nearby);
    assert!(matches!(
        early.events.recv().await,
        Some(SendEvent::Connected(_))
    ));
    for _ in 0..MAX_DECLINES {
        let sending = start_send(&sender, receiver.address, DropTarget::Nearby);
        let files = SendCommand::Files(vec![file("a", b"a")]);
        sending.commands.send(files).await.unwrap();
        let id = receiver.asked().await;
        receiver.service.answer(id, false);
        assert!(matches!(
            sending.result.await.unwrap(),
            Err(SendError::Declined)
        ));
        receiver.end().await;
    }
    let files = || vec![file("a", b"a")];
    // A connection from before the declines is no way around the block.
    let command = SendCommand::Files(files());
    early.commands.send(command).await.unwrap();
    let result = early.result.await.unwrap();
    assert!(matches!(result, Err(SendError::NotAllowed)), "{result:?}");
    let result = send_files(&sender, receiver.address, DropTarget::Nearby, files()).await;
    assert!(
        matches!(result, Err(SendError::Connection(_))),
        "{result:?}"
    );
    assert!(receiver.events.try_recv().is_err());

    receiver.service.set_receiving(Receiving::Everyone);
    let sending = start_send(&sender, receiver.address, DropTarget::Nearby);
    sending
        .commands
        .send(SendCommand::Files(files()))
        .await
        .unwrap();
    receiver.asked().await;
}

#[tokio::test]
async fn one_offer_for_each_sender_and_two_in_total() {
    let mut receiver = Receiver::start(Receiving::Everyone).await;
    let devices = [Dev::new("One"), Dev::new("Two"), Dev::new("Three")];
    let mut waiting = Vec::new();
    for device in &devices[..MAX_TRANSFERS] {
        let sending = start_send(device, receiver.address, DropTarget::Nearby);
        let files = SendCommand::Files(vec![file("a", b"a")]);
        sending.commands.send(files).await.unwrap();
        waiting.push((receiver.asked().await, sending));
        // A second offer from the same device, or a third from anyone.
        let result = send_files(
            device,
            receiver.address,
            DropTarget::Nearby,
            vec![file("b", b"b")],
        )
        .await;
        assert!(matches!(result, Err(SendError::Busy)), "{result:?}");
    }
    let third = || {
        send_files(
            &devices[2],
            receiver.address,
            DropTarget::Nearby,
            vec![file("c", b"c")],
        )
    };
    assert!(matches!(third().await, Err(SendError::Busy)));

    let (id, sending) = waiting.remove(0);
    receiver.service.answer(id, true);
    assert_eq!(sending.result.await.unwrap().unwrap(), 1);
    receiver.end().await;
    // The place is free again.
    let sending = start_send(&devices[2], receiver.address, DropTarget::Nearby);
    let files = SendCommand::Files(vec![file("c", b"c")]);
    sending.commands.send(files).await.unwrap();
    receiver.asked().await;
}

#[tokio::test]
async fn no_answer_in_a_minute_means_no() {
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let sending = start_send(&sender, receiver.address, target);
    let files = SendCommand::Files(vec![file("a", b"a")]);
    sending.commands.send(files).await.unwrap();
    let id = receiver.asked().await;

    tokio::time::pause();
    tokio::time::advance(ANSWER_TIME + Duration::from_secs(1)).await;
    tokio::time::resume();
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Ended(ReceiveEnd::NoAnswer)
    );
    let result = sending.result.await.unwrap();
    assert!(matches!(result, Err(SendError::Declined)), "{result:?}");
    // Too late now.
    receiver.service.answer(id, true);
    receiver.assert_nothing_kept();
}

#[tokio::test]
async fn the_nearby_window_closes_by_itself_even_under_an_open_sheet() {
    let sender = Dev::new("iPhone");
    let mut receiver = Receiver::start(Receiving::Everyone).await;
    let mut raw = Raw::connect(&sender, receiver.address, true).await.unwrap();
    raw.write(PacketType::FileOffer, &offer(7, "a", 1)).await;
    let id = receiver.asked().await;
    // Only the window's clock moves, not the sheet's.
    receiver.service.expire_window_for_test();
    assert_eq!(receiver.service.receiving(), Receiving::Known);
    receiver.service.answer(id, true);
    let (kind, payload) = raw.read().await.unwrap();
    assert_eq!(kind, TYPE_FILE_REPLY);
    assert_eq!(
        FileReply::decode(&payload).unwrap().status,
        ReplyStatus::Declined.wire_id()
    );
    assert!(Raw::connect(&sender, receiver.address, true).await.is_err());
    receiver.assert_nothing_kept();
}

// ---- cancel and loss ----

#[tokio::test]
async fn pulling_back_ends_quietly_on_both_sides() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let sending = start_send(&sender, receiver.address, target);
    sending.commands.send(photo_here(false)).await.unwrap();
    sending.commands.send(SendCommand::Cancel).await.unwrap();
    assert!(matches!(
        sending.result.await.unwrap(),
        Err(SendError::Cancelled)
    ));
    receiver.event().await;
    assert!(matches!(
        receiver.event().await.1,
        ReceiveEvent::Near {
            near: DropNear::Gone,
            ..
        }
    ));
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Ended(ReceiveEnd::SenderCancelled)
    );
}

#[tokio::test]
async fn stopping_half_way_leaves_no_partial_file_whoever_stops() {
    #[derive(Debug, Clone, Copy)]
    enum Stop {
        SenderCancels,
        ConnectionLost,
        ReceiverCancels,
        DiskFull,
        BrokenOffset,
        ReceiverQuits,
    }
    for stop in [
        Stop::SenderCancels,
        Stop::ConnectionLost,
        Stop::ReceiverCancels,
        Stop::DiskFull,
        Stop::BrokenOffset,
        Stop::ReceiverQuits,
    ] {
        let (sender, mut receiver) = pair(DeviceKind::Personal).await;
        let mut raw = Raw::connect(&sender, receiver.address, false)
            .await
            .unwrap();
        raw.write(PacketType::FileOffer, &offer(9, "a.bin", 100))
            .await;
        let (id, _) = receiver.event().await;
        assert_eq!(raw.read().await.unwrap().0, TYPE_FILE_REPLY);
        let half = FileData::encode(9, 0, 0, &[5; 50]).unwrap();
        raw.write(PacketType::FileData, &half).await;
        while receiver.disk.lock().unwrap().partial.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let expected = match stop {
            Stop::SenderCancels => {
                raw.write(PacketType::FileCancel, &[0, 0, 0, 9, 0]).await;
                ReceiveEnd::SenderCancelled
            }
            Stop::ConnectionLost => {
                std::mem::drop(raw);
                ReceiveEnd::Failed
            }
            Stop::ReceiverCancels => {
                receiver.service.cancel(id);
                assert_eq!(raw.read().await.unwrap().0, 24);
                ReceiveEnd::Declined
            }
            Stop::DiskFull => {
                receiver.disk.lock().unwrap().full = true;
                let rest = FileData::encode(9, 0, 50, &[5; 50]).unwrap();
                raw.write(PacketType::FileData, &rest).await;
                assert_eq!(raw.read().await.unwrap().0, 24);
                ReceiveEnd::Failed
            }
            Stop::BrokenOffset => {
                raw.write(PacketType::FileData, &half).await;
                assert_eq!(raw.read().await.unwrap().0, 24);
                ReceiveEnd::Failed
            }
            Stop::ReceiverQuits => {
                receiver.task.abort();
                ReceiveEnd::Failed
            }
        };
        assert_eq!(
            receiver.end().await,
            ReceiveEvent::Ended(expected),
            "{stop:?}"
        );
        receiver.assert_nothing_kept();
    }
}

#[tokio::test]
async fn a_file_that_shrinks_while_sending_is_cancelled() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let target = DropTarget::Trusted(receiver.dev.key());
    let mut short = file("a", &vec![1; 40_000]);
    short.size = 90_000;
    let result = send_files(&sender, receiver.address, target, vec![short]).await;
    assert!(matches!(result, Err(SendError::Unreadable)), "{result:?}");
    assert_eq!(
        receiver.end().await,
        ReceiveEvent::Ended(ReceiveEnd::SenderCancelled)
    );
    receiver.assert_nothing_kept();
}

// ---- a sender that breaks the rules ----

#[tokio::test]
async fn session_messages_and_oversized_or_early_ones_close_the_connection() {
    let grid = {
        let mut near = vec![1, 1, 0, 1];
        near.resize(4 + DROP_GRID_LEN, 0);
        near
    };
    // (nearby, kind, payload)
    let cases: Vec<(bool, PacketType, Vec<u8>)> = vec![
        (false, PacketType::Hello, vec![0; 20]),
        (false, PacketType::Mouse, vec![0; 20]),
        (false, PacketType::Key, vec![0; 8]),
        (false, PacketType::Clipboard, b"hi".to_vec()),
        (false, PacketType::Control, vec![0; 8]),
        (false, PacketType::DropHello, vec![1, 0, 1]),
        (false, PacketType::DropNear, vec![1, 0, 0xff, 0xff]),
        (false, PacketType::DropNear, vec![0; 4000]),
        (false, PacketType::DropMotion, vec![0; 9]),
        (false, PacketType::DropPreview, vec![0xff; 64 * 1024 + 1]),
        (false, PacketType::FileData, vec![0; 20]),
        (false, PacketType::FileReply, vec![0; 9]),
        // A Saved device's picture waits for the yes.
        (false, PacketType::DropPreview, JPEG.to_vec()),
        (true, PacketType::DropPreview, JPEG.to_vec()),
        (true, PacketType::DropNear, grid),
    ];
    for (nearby, kind, payload) in cases {
        let (sender, mut receiver) = pair(DeviceKind::Saved).await;
        receiver.service.set_receiving(Receiving::Everyone);
        let mut raw = Raw::connect(&sender, receiver.address, nearby)
            .await
            .unwrap();
        raw.write(kind, &payload).await;
        raw.assert_closed().await;
        assert!(receiver.events.try_recv().is_err(), "{kind:?}");
    }
}

#[tokio::test]
async fn a_huge_declared_length_is_refused_before_it_is_read() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    let mut raw = Raw::connect(&sender, receiver.address, false)
        .await
        .unwrap();
    // Only the header: 16 MiB is legal in a session, never in a Drop.
    let mut header = packet(TYPE_FILE_DATA, 0, &[]);
    header[12..16].copy_from_slice(&(16u32 * 1024 * 1024).to_be_bytes());
    raw.0.write_all(&header).await.unwrap();
    raw.0.flush().await.unwrap();
    raw.assert_closed().await;
}

#[tokio::test]
async fn the_wrong_kind_of_hello_is_refused() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    receiver.service.set_receiving(Receiving::Everyone);
    for nearby in [false, true] {
        let config =
            client_config(&sender.device.identity, PeerVerification::AnyKeyForPairing).unwrap();
        let stream = TcpStream::connect(receiver.address).await.unwrap();
        let mut raw = Raw(TlsConnector::from(config)
            .connect(drop_server_name(nearby), stream)
            .await
            .unwrap());
        let hello = sender.device.hello(0, !nearby, "x").unwrap();
        raw.0.write_all(&hello).await.unwrap();
        raw.0.flush().await.unwrap();
        raw.assert_closed().await;
    }
}

#[tokio::test]
async fn too_much_motion_is_dropped_and_changes_nothing() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let mut raw = Raw::connect(&sender, receiver.address, false)
        .await
        .unwrap();
    raw.write(PacketType::DropNear, &[1, 1, 0, 1]).await;
    let motion = packet(PacketType::DropMotion.wire_id(), 0, &[0; 8]);
    raw.0.write_all(&motion.repeat(2000)).await.unwrap();
    raw.write(PacketType::FileOffer, &offer(1, "a", 1)).await;
    raw.write(
        PacketType::FileData,
        &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9],
    )
    .await;
    let mut shown = 0;
    loop {
        match receiver.event().await.1 {
            ReceiveEvent::Motion(_) => shown += 1,
            ReceiveEvent::Saved(_) => break,
            ReceiveEvent::Ended(why) => panic!("{why:?}"),
            _ => {}
        }
    }
    // At most one second's worth, or two if a second turned over.
    assert!((1..=240).contains(&shown), "{shown}");
}

#[tokio::test]
async fn a_bad_offer_is_refused_without_asking_anyone() {
    for (payload, status) in [
        (offer(3, "../up", 1), ReplyStatus::BadName),
        (offer(3, "a", u64::MAX), ReplyStatus::TooLarge),
        (vec![0, 0, 0, 3, 0xff, 0xff], ReplyStatus::Declined),
    ] {
        let (sender, mut receiver) = pair(DeviceKind::Saved).await;
        let mut raw = Raw::connect(&sender, receiver.address, false)
            .await
            .unwrap();
        raw.0
            .write_all(&packet(TYPE_FILE_OFFER, 0, &payload))
            .await
            .unwrap();
        raw.0.flush().await.unwrap();
        let (kind, reply) = raw.read().await.unwrap();
        assert_eq!(kind, TYPE_FILE_REPLY);
        let reply = FileReply::decode(&reply).unwrap();
        assert_eq!((reply.transfer_id, reply.status), (3, status.wire_id()));
        assert!(receiver.events.try_recv().is_err());
    }
}

#[test]
fn only_the_same_network_counts_as_near() {
    use crate::receive::reach_of;
    use oyna_core::Reach;
    for (address, reach) in [
        ("192.168.1.4", Reach::Lan),
        ("169.254.3.4", Reach::Lan),
        ("::ffff:10.0.0.2", Reach::Lan),
        ("fe80::1", Reach::Lan),
        ("fd00::1", Reach::Lan),
        ("100.100.1.1", Reach::Relay),
        ("8.8.8.8", Reach::Relay),
        ("2001:db8::1", Reach::Relay),
    ] {
        assert_eq!(reach_of(address.parse().unwrap()), reach, "{address}");
    }
}

// ---- show my screen there ----

async fn ask_to_show(from: &Dev, receiver: &Receiver) -> Sending {
    let target = DropTarget::Trusted(receiver.dev.key());
    let sending = start_send(from, receiver.address, target);
    sending
        .commands
        .send(SendCommand::Show(5901))
        .await
        .unwrap();
    sending
}

#[tokio::test]
async fn a_screen_opens_only_after_a_yes_even_between_my_devices() {
    for kind in [DeviceKind::Personal, DeviceKind::Saved] {
        let (sender, mut receiver) = pair(kind).await;
        let sending = ask_to_show(&sender, &receiver).await;
        let (id, ReceiveEvent::Show(peer)) = receiver.event().await else {
            panic!("not asked");
        };
        assert_eq!(peer.key, sender.key());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(receiver.events.try_recv().is_err(), "opened by itself");

        receiver.service.answer(id, true);
        // Where the connection came from, not what a message said.
        let open = ReceiveEvent::Open {
            host: "127.0.0.1".into(),
            port: 5901,
        };
        assert_eq!(receiver.event().await, (id, open));
        assert_eq!(sending.result.await.unwrap().unwrap(), 0);
        receiver.assert_nothing_kept();
    }
}

#[tokio::test]
async fn a_no_and_a_change_of_mind_open_nothing() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let sending = ask_to_show(&sender, &receiver).await;
    let (id, _) = receiver.event().await;
    // A second question from the same device waits its turn.
    let second = ask_to_show(&sender, &receiver).await;
    assert!(matches!(second.result.await.unwrap(), Err(SendError::Busy)));
    receiver.service.answer(id, false);
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Ended(ReceiveEnd::Declined)
    );
    assert!(matches!(
        sending.result.await.unwrap(),
        Err(SendError::Declined)
    ));

    let sending = ask_to_show(&sender, &receiver).await;
    let (id, _) = receiver.event().await;
    sending.commands.send(SendCommand::Cancel).await.unwrap();
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Ended(ReceiveEnd::SenderCancelled)
    );
    receiver.service.answer(id, true);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(receiver.events.try_recv().is_err(), "a late yes opened it");
}

#[tokio::test]
async fn a_device_that_may_not_send_cannot_ask_to_show_either() {
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    receiver
        .dev
        .trust()
        .set_feature_switches(&sender.key(), FeatureSwitches::NONE)
        .unwrap();
    let sending = ask_to_show(&sender, &receiver).await;
    assert!(matches!(
        sending.result.await.unwrap(),
        Err(SendError::NotAllowed)
    ));
    assert!(receiver.events.try_recv().is_err(), "it was shown");

    // Removed while the question is on the screen.
    let (sender, mut receiver) = pair(DeviceKind::Saved).await;
    let sending = ask_to_show(&sender, &receiver).await;
    let (id, _) = receiver.event().await;
    receiver
        .dev
        .trust()
        .remove_saved_device(&sender.key())
        .unwrap();
    receiver.service.answer(id, true);
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Ended(ReceiveEnd::Refused)
    );
    assert!(sending.result.await.unwrap().is_err());
}

#[tokio::test]
async fn a_stranger_or_a_rule_breaker_cannot_ask_to_show() {
    let stranger = Dev::new("Stranger");
    let mut open = Receiver::start(Receiving::Everyone).await;
    let mut raw = Raw::connect(&stranger, open.address, true).await.unwrap();
    raw.write(PacketType::DropShow, &[23, 13]).await;
    raw.assert_closed().await;
    assert!(open.events.try_recv().is_err(), "a stranger was shown");

    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let mut raw = Raw::connect(&sender, receiver.address, false)
        .await
        .unwrap();
    raw.write(PacketType::DropShow, &[0, 0]).await;
    raw.assert_closed().await;
    assert!(receiver.events.try_recv().is_err(), "port 0 was shown");

    // Nothing may follow the question.
    let mut raw = Raw::connect(&sender, receiver.address, false)
        .await
        .unwrap();
    raw.write(PacketType::DropShow, &[23, 13]).await;
    raw.write(PacketType::DropShow, &[23, 14]).await;
    raw.assert_closed().await;
    assert!(matches!(receiver.event().await.1, ReceiveEvent::Show(_)));
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Ended(ReceiveEnd::Failed)
    );
}

#[tokio::test]
async fn an_unanswered_screen_is_a_no() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let sending = ask_to_show(&sender, &receiver).await;
    assert!(matches!(receiver.event().await.1, ReceiveEvent::Show(_)));
    tokio::time::pause();
    tokio::time::advance(ANSWER_TIME + Duration::from_secs(1)).await;
    tokio::time::resume();
    assert!(matches!(
        sending.result.await.unwrap(),
        Err(SendError::Declined)
    ));
    assert_eq!(
        receiver.event().await.1,
        ReceiveEvent::Ended(ReceiveEnd::NoAnswer)
    );
}

#[tokio::test]
async fn battery_is_personal_pinned_and_never_opens_a_transfer() {
    let mut receiver = Receiver::start(Receiving::Known).await;
    let sender = Dev::new("Laptop");
    sender.trusts(&receiver.dev, DeviceKind::Personal);
    receiver.dev.trusts(&sender, DeviceKind::Personal);
    let key = receiver.dev.key();
    receiver.service.set_battery(0x032a);
    assert_eq!(
        battery(&sender.device, receiver.address, key)
            .await
            .unwrap(),
        0x032a
    );
    receiver.service.set_battery(0x0365);
    assert_eq!(
        battery(&sender.device, receiver.address, key)
            .await
            .unwrap(),
        255
    );
    let other = Dev::new("Other");
    sender.trusts(&other, DeviceKind::Personal);
    assert!(
        battery(&sender.device, receiver.address, other.key())
            .await
            .is_err()
    );
    let saved = Dev::new("Visitor");
    saved.trusts(&receiver.dev, DeviceKind::Personal);
    receiver.dev.trusts(&saved, DeviceKind::Saved);
    assert!(battery(&saved.device, receiver.address, key).await.is_err());
    receiver.service.set_receiving(Receiving::Off);
    assert!(
        battery(&sender.device, receiver.address, key)
            .await
            .is_err()
    );
    assert!(receiver.events.try_recv().is_err());
}

#[tokio::test]
async fn personal_action_requires_fresh_local_claim() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let key = receiver.dev.key();
    let address = receiver.address;
    let device = sender.device.clone();
    let task = tokio::spawn(async move { request_action(&device, address, key, 1).await });
    let (id, event) = receiver.event().await;
    assert!(matches!(event, ReceiveEvent::Action { code: 1, .. }));
    assert!(!receiver.service.claim_action(id + 1));
    assert!(receiver.service.claim_action(id));
    assert!(!receiver.service.claim_action(id));
    receiver.service.answer(id, true);
    assert!(task.await.unwrap().unwrap());
    assert!(
        request_action(&sender.device, address, key, 99)
            .await
            .is_err()
    );
    let device = sender.device;
    let task = tokio::spawn(async move { request_action(&device, address, key, 1).await });
    let (id, _) = receiver.event().await;
    receiver.service.answer(id, true);
    assert!(!task.await.unwrap().unwrap());
    assert!(!receiver.service.claim_action(id));
}

#[tokio::test]
async fn action_refuses_guests_and_revocation_during_approval() {
    let (saved, mut r) = pair(DeviceKind::Saved).await;
    assert!(
        request_action(&saved.device, r.address, r.dev.key(), 12)
            .await
            .is_err()
    );
    assert!(r.events.try_recv().is_err());
    let (a, mut b) = pair(DeviceKind::Personal).await;
    let key = b.dev.key();
    let address = b.address;
    let sender = a.device.clone();
    let task = tokio::spawn(async move { request_action(&sender, address, key, 12).await });
    let (id, event) = b.event().await;
    assert!(matches!(event, ReceiveEvent::Action { code: 12, .. }));
    b.dev
        .trust()
        .revoke(&a.key(), &b.dev.device.identity, 2)
        .unwrap();
    assert!(!b.service.claim_action(id));
    b.service.answer(id, false);
    assert!(!task.await.unwrap().unwrap());
}

#[tokio::test]
async fn action_rejects_overlapping_requests_and_stale_camera_approval() {
    let (sender, mut receiver) = pair(DeviceKind::Personal).await;
    let key = receiver.dev.key();
    let address = receiver.address;
    let device = sender.device.clone();
    let first = tokio::spawn(async move { request_action(&device, address, key, 12).await });
    let (id, event) = receiver.event().await;
    assert!(matches!(event, ReceiveEvent::Action { code: 12, .. }));
    assert!(
        tokio::time::timeout(
            Duration::from_secs(5),
            request_action(&sender.device, address, key, 9),
        )
        .await
        .unwrap()
        .is_err()
    );
    assert!(receiver.events.try_recv().is_err());
    let mode = receiver.service.receiving();
    receiver.service.set_receiving(Receiving::Off);
    receiver.service.set_receiving(mode);
    assert!(!receiver.service.claim_action(id));
    receiver.service.answer(id, false);
    assert!(!first.await.unwrap().unwrap());
}

#[tokio::test]
async fn personal_share_only_returns_picked_snapshots_to_one_peer() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    let target = receiver.dev.key();
    let addr = receiver.address;
    let service = &receiver.service;
    let key = sender.key();
    let data = vec![4; 75_000];
    assert!(
        service
            .publish_shared(key, 1, "../folder", vec![1])
            .is_err()
    );
    service
        .publish_shared(key, 1, "report.pdf", data.clone())
        .unwrap();
    let list = read_shared(&sender.device, addr, target, "index")
        .await
        .unwrap();
    let index: serde_json::Value = serde_json::from_slice(&list).unwrap();
    let id = index["files"][0]["id"].as_str().unwrap();
    assert_eq!(
        read_shared(&sender.device, addr, target, id).await.unwrap(),
        data
    );
    assert!(
        read_shared(&sender.device, addr, target, "report.pdf")
            .await
            .is_err()
    );
    let guest = Dev::new("Other");
    guest.trusts(&receiver.dev, DeviceKind::Personal);
    receiver.dev.trusts(&guest, DeviceKind::Personal);
    assert!(read_shared(&guest.device, addr, target, id).await.is_err());
    service.set_receiving(Receiving::Off);
    service.set_receiving(Receiving::Known);
    assert!(read_shared(&sender.device, addr, target, id).await.is_err());
}

#[tokio::test]
async fn watch_does_not_publish_pixels_and_idle_requires_activity() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    let service = &receiver.service;
    let key = sender.key();
    let target = receiver.dev.key();
    let addr = receiver.address;
    let frame = vec![8; 640 * 360 * 4];
    service.publish_shared(key, 6, "", vec![]).unwrap();
    service.publish_shared(key, 2, "", frame.clone()).unwrap();
    assert_eq!(
        read_shared(&sender.device, addr, target, "frame")
            .await
            .unwrap(),
        frame
    );
    for _ in 0..10 {
        assert_eq!(
            service.publish_shared(key, 4, "", vec![0; 1024]).unwrap(),
            1
        );
    }
    assert!(
        read_shared(&sender.device, addr, target, "frame")
            .await
            .is_err()
    );
    for _ in 0..6 {
        assert_eq!(
            service.publish_shared(key, 4, "", vec![255; 1024]).unwrap(),
            1
        );
    }
    assert_eq!(
        service.publish_shared(key, 4, "", vec![255; 1024]).unwrap(),
        2
    );
    let list = read_shared(&sender.device, addr, target, "index")
        .await
        .unwrap();
    let index: serde_json::Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(index["event"].as_str().unwrap().len(), 32);
    assert_eq!(index["window"], false);
}

#[tokio::test]
async fn sharing_rechecks_permissions_and_drops_transient_changes() {
    let (sender, receiver) = pair(DeviceKind::Personal).await;
    let key = sender.key();
    let target = receiver.dev.key();
    let addr = receiver.address;
    let service = &receiver.service;
    service
        .publish_shared(key, 1, "private.txt", vec![1])
        .unwrap();
    receiver
        .dev
        .trust()
        .set_permissions(&key, oyna_core::Permissions::VIEW)
        .unwrap();
    assert!(service.publish_shared(key, 1, "new.txt", vec![2]).is_err());
    let list = read_shared(&sender.device, addr, target, "index")
        .await
        .unwrap();
    let index: serde_json::Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(index["files"], serde_json::json!([]));
    assert!(
        service
            .publish_shared(key, 2, "", vec![0; 640 * 360 * 4])
            .is_err()
    );
    service.publish_shared(key, 6, "", vec![]).unwrap();
    for v in [0, 255, 0, 255, 255] {
        assert_eq!(
            service.publish_shared(key, 3, "", vec![v; 1024]).unwrap(),
            1
        );
    }
    assert_eq!(
        service.publish_shared(key, 3, "", vec![255; 1024]).unwrap(),
        2
    );
    service.publish_shared(key, 7, "", vec![]).unwrap();
    let mut switches = FeatureSwitches::default_for(DeviceKind::Personal);
    switches.set(FeatureSwitches::NOTIFICATIONS, false);
    receiver
        .dev
        .trust()
        .set_feature_switches(&key, switches)
        .unwrap();
    assert!(service.publish_shared(key, 3, "", vec![255; 1024]).is_err());
    let list = read_shared(&sender.device, addr, target, "index")
        .await
        .unwrap();
    let index: serde_json::Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(index["event"], "");
}

#[tokio::test]
async fn preview_revision_tracks_pixel_changes_and_capture_lifetime() {
    let (viewer, host) = pair(DeviceKind::Personal).await;
    let service = &host.service;
    let key = viewer.key();
    let index = || async {
        let data = read_shared(&viewer.device, host.address, host.dev.key(), "index")
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&data).unwrap()
    };

    let mut pixels = vec![9; 640 * 360 * 4];
    service.publish_shared(key, 6, "", vec![]).unwrap();
    assert!(index().await.get("frameId").is_none());
    service.publish_shared(key, 2, "", pixels.clone()).unwrap();
    let first = index().await;
    assert_eq!(first["frameId"].as_str().unwrap().len(), 32);
    service.publish_shared(key, 2, "", pixels.clone()).unwrap();
    assert_eq!(index().await, first);

    // A single changed byte at the end must invalidate the cached picture.
    *pixels.last_mut().unwrap() += 1;
    service.publish_shared(key, 2, "", pixels.clone()).unwrap();
    let changed = index().await;
    assert_ne!(changed["frameId"], first["frameId"]);
    assert_eq!(
        read_shared(&viewer.device, host.address, host.dev.key(), "frame")
            .await
            .unwrap(),
        pixels
    );
    service.publish_shared(key, 5, "", vec![]).unwrap();
    assert!(index().await.get("frameId").is_none());
    service.publish_shared(key, 6, "", vec![]).unwrap();
    service.publish_shared(key, 2, "", pixels).unwrap();
    assert_ne!(index().await["frameId"], changed["frameId"]);

    viewer
        .trust()
        .set_permissions(&host.dev.key(), oyna_core::Permissions::FILES)
        .unwrap();
    let hidden = index().await;
    assert_eq!(hidden["window"], false);
    assert!(hidden.get("frameId").is_none());
    assert!(
        read_shared(&viewer.device, host.address, host.dev.key(), "frame")
            .await
            .is_err()
    );
}

pub(super) fn clipboard_fixture() -> (Arc<DropService>, tempfile::TempDir, Key, Key) {
    let dev = Dev::new("test");
    let a = Dev::new("a");
    let b = Dev::new("b");
    dev.trusts(&a, DeviceKind::Personal);
    dev.trusts(&b, DeviceKind::Personal);
    let service = DropService::new(
        dev.device,
        Arc::new(App {
            disk: Arc::default(),
            events: mpsc::channel(1).0,
        }),
    );
    service.set_receiving(Receiving::Known);
    (service, dev.dir, a.key(), b.key())
}

mod clipboard_tests {
    use super::*;
    use oyna_protocol::universal_clipboard as wire;

    struct Board {
        local: Mutex<(u64, Option<u64>)>,
        writes: mpsc::Sender<(String, u64, Key)>,
    }
    impl clipboard::Listener for Board {
        fn local(&self) -> (u64, Option<u64>) {
            *self.local.lock().unwrap()
        }
        fn write(&self, text: String, token: u64, key: Key) -> bool {
            self.writes.try_send((text, token, key)).is_ok()
        }
    }

    fn enable(receiver: &Receiver) -> (Arc<Board>, mpsc::Receiver<(String, u64, Key)>) {
        let (writes, rx) = mpsc::channel(4);
        let board = Arc::new(Board {
            local: Mutex::new((7, Some(3000))),
            writes,
        });
        receiver.service.start_clipboard(board.clone());
        receiver.service.set_clipboard_active(true);
        (board, rx)
    }

    async fn connect(sender: &Dev, target: &Receiver) -> std::io::Result<Raw> {
        connect_mode(sender, target, 1).await
    }

    async fn connect_mode(sender: &Dev, target: &Receiver, mode: u8) -> std::io::Result<Raw> {
        let config = client_config(
            &sender.device.identity,
            PeerVerification::Trusted(sender.device.trust.clone()),
        )
        .unwrap();
        let tcp = TcpStream::connect(target.address).await?;
        let mut raw = Raw(TlsConnector::from(config)
            .connect(clipboard::NAME.try_into().unwrap(), tcp)
            .await?);
        let (kind, data) = raw.read().await?;
        assert_eq!(kind, 56);
        assert_eq!(data, [mode]);
        Ok(raw)
    }

    struct Changes(mpsc::Sender<()>);
    impl clipboard::NoticeListener for Changes {
        fn notices_changed(&self) {
            let _ = self.0.try_send(());
        }
    }

    async fn wait_notice(rx: &mut mpsc::Receiver<()>) {
        tokio::time::timeout(Duration::from_secs(4), rx.recv())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn mobile_announce_only_and_expiry() {
        let (a, b) = pair(DeviceKind::Personal).await;
        let (board, mut writes) = enable(&b);
        let (tx, mut changes) = mpsc::channel(4);
        b.service
            .start_mobile_clipboard(board, Arc::new(Changes(tx)));
        b.service.set_clipboard_active(true);
        let stalled = Dev::new("other");
        stalled.trusts(&b.dev, DeviceKind::Personal);
        b.dev.trusts(&stalled, DeviceKind::Personal);
        let _idle = connect_mode(&stalled, &b, 0).await.unwrap();
        for life in [1, 120] {
            let mut raw = connect_mode(&a, &b, 0).await.unwrap();
            raw.0
                .write_all(&wire::announce([1; 16], 1, life).unwrap())
                .await
                .unwrap();
            raw.assert_closed().await;
        }
        wait_notice(&mut changes).await;
        assert_eq!(b.service.clipboard_notices().len(), 1);
        assert!(!b.service.paste_clipboard(a.key()).await);
        wait_notice(&mut changes).await;
        assert!(b.service.clipboard_notices().is_empty());
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn mobile_late_discovery_and_explicit_paste() {
        let a = Receiver::start(Receiving::Known).await;
        let b = Receiver::start(Receiving::Known).await;
        a.dev.trusts(&b.dev, DeviceKind::Personal);
        b.dev.trusts(&a.dev, DeviceKind::Personal);
        let _source = enable(&a);
        let (board, mut writes) = enable(&b);
        *board.local.lock().unwrap() = (8, Some(0));
        let (tx, mut changes) = mpsc::channel(8);
        b.service
            .start_mobile_clipboard(board, Arc::new(Changes(tx)));
        b.service.set_clipboard_active(true);
        let key = a.dev.key();
        b.service.set_clipboard_peers([(key, a.address)]);
        a.service.clipboard_copied(Some("hello".into()), 7);
        let peers = [(b.dev.key(), b.address)];
        let source = a.service.clone();
        std::thread::spawn(move || source.set_clipboard_peers(peers))
            .join()
            .unwrap();
        wait_notice(&mut changes).await;
        assert_eq!(b.service.clipboard_notices().len(), 1);
        assert!(writes.try_recv().is_err());
        assert!(b.service.paste_clipboard(key).await);
        assert!(matches!(writes.try_recv(),Ok((t,8,k)) if t=="hello" && k==key));
        assert!(writes.try_recv().is_err());
        b.service.set_clipboard_peers([]);
        wait_notice(&mut changes).await;
        assert!(b.service.clipboard_notices().is_empty());
        a.service.set_clipboard_peers([]);
        b.service.set_clipboard_peers([(key, a.address)]);
        a.service.set_clipboard_peers(peers);
        wait_notice(&mut changes).await;
        a.service.clipboard_copied(None, 8);
        assert!(!b.service.paste_clipboard(key).await);
        wait_notice(&mut changes).await;
        assert!(b.service.clipboard_notices().is_empty());
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn mobile_stale_or_denied_pull() {
        for case in [
            "locked source",
            "locked target",
            "off",
            "demoted",
            "revoked",
            "changed",
            "replaced",
            "wrong address",
        ] {
            let a = Receiver::start(Receiving::Known).await;
            let b = Receiver::start(Receiving::Known).await;
            a.dev.trusts(&b.dev, DeviceKind::Personal);
            b.dev.trusts(&a.dev, DeviceKind::Personal);
            let (source, _) = enable(&a);
            let (board, mut writes) = enable(&b);
            let (tx, mut changes) = mpsc::channel(4);
            b.service
                .start_mobile_clipboard(board, Arc::new(Changes(tx)));
            b.service.set_clipboard_active(true);
            let key = a.dev.key();
            b.service.set_clipboard_peers([(key, a.address)]);
            a.service.set_clipboard_peers([(b.dev.key(), b.address)]);
            a.service.clipboard_copied(Some("copy".into()), 7);
            tokio::time::timeout(Duration::from_secs(4), changes.recv())
                .await
                .unwrap()
                .unwrap();
            match case {
                "locked source" => a.service.set_clipboard_active(false),
                "locked target" => b.service.set_clipboard_active(false),
                "off" => {
                    for on in [false, true] {
                        a.dev
                            .device
                            .set_universal_clipboard(&b.dev.key(), on)
                            .unwrap();
                    }
                }
                "demoted" => a.dev.trusts(&b.dev, DeviceKind::Saved),
                "revoked" => {
                    a.dev
                        .trust()
                        .revoke(&b.dev.key(), &a.dev.device.identity, 3)
                        .unwrap();
                }
                "changed" => source.local.lock().unwrap().0 += 1,
                "replaced" => {
                    a.service.set_clipboard_peers([]);
                    a.service.clipboard_copied(Some("next".into()), 7);
                }
                _ => b.service.set_clipboard_peers([(key, b.address)]),
            }
            assert!(!b.service.paste_clipboard(key).await, "{case}");
            assert!(writes.try_recv().is_err());
        }
    }

    #[test]
    fn clipboard_switch_persists_without_changing_other_features() {
        let a = Dev::new("source");
        let b = Dev::new("target");
        let key = b.key();
        assert!(a.device.universal_clipboard(&key).is_err());
        a.trusts(&b, DeviceKind::Saved);
        assert!(!a.device.universal_clipboard(&key).unwrap());
        assert!(a.device.set_universal_clipboard(&key, true).is_err());
        a.trusts(&b, DeviceKind::Personal);
        let epoch = a.trust().clipboard_epoch();
        assert!(a.device.universal_clipboard(&key).unwrap());
        a.device.set_universal_clipboard(&key, false).unwrap();
        let store =
            TrustStore::load_or_create(&a.device.identity, a.trust().keystore(), a.dir.path())
                .unwrap();
        let mut expected = FeatureSwitches::default_for(DeviceKind::Personal);
        expected.set(FeatureSwitches::UNIVERSAL_CLIPBOARD, false);
        assert_eq!(store.device(&key).unwrap().feature_switches, expected);
        a.device.set_universal_clipboard(&key, true).unwrap();
        assert_ne!(epoch, a.trust().clipboard_epoch());
        a.trust().revoke(&key, &a.device.identity, 3).unwrap();
        assert!(a.device.universal_clipboard(&key).is_err());
    }

    #[tokio::test]
    async fn clipboard_delivery_and_no_replay() {
        let a = Receiver::start(Receiving::Known).await;
        let b = Receiver::start(Receiving::Known).await;
        a.dev.trusts(&b.dev, DeviceKind::Personal);
        b.dev.trusts(&a.dev, DeviceKind::Personal);
        let (_source, _) = enable(&a);
        let (_target, mut writes) = enable(&b);
        a.service.clipboard_copied(Some("offline".into()), 7);
        a.service.set_clipboard_peers([(b.dev.key(), b.address)]);
        a.service.set_clipboard_active(false);
        a.service.clipboard_copied(Some("locked".into()), 7);
        a.service.set_clipboard_active(true);
        a.service.clipboard_copied(Some("hello".into()), 7);
        let (text, token, key) = tokio::time::timeout(Duration::from_secs(4), writes.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(text == "hello" && token == 7 && key == a.dev.key());
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn clipboard_checks_policy_before_ready() {
        let (a, b) = pair(DeviceKind::Saved).await;
        let _board = enable(&b);
        let guest = Dev::new("guest");
        guest.trusts(&b.dev, DeviceKind::Personal);
        assert!(connect(&guest, &b).await.is_err());
        b.dev
            .trust()
            .add_once(&guest.as_peer(), Platform::Ios, 1, Duration::from_secs(60))
            .unwrap();
        assert!(connect(&guest, &b).await.is_err());
        assert!(connect(&a, &b).await.is_err());
        b.dev.trusts(&a, DeviceKind::Personal);
        let device = &b.dev.device;
        device.set_universal_clipboard(&a.key(), false).unwrap();
        assert!(!device.universal_clipboard(&a.key()).unwrap());
        assert!(connect(&a, &b).await.is_err());
        device.set_universal_clipboard(&a.key(), true).unwrap();
        b.service.set_clipboard_active(false);
        assert!(connect(&a, &b).await.is_err());
        b.service.set_clipboard_active(true);
        assert!(connect(&a, &b).await.is_ok());
    }

    #[tokio::test]
    async fn clipboard_skips_unknown_and_recent_local_changes() {
        let (a, b) = pair(DeviceKind::Personal).await;
        let (board, mut writes) = enable(&b);
        for age in [None, Some(2999)] {
            *board.local.lock().unwrap() = (8, age);
            let mut raw = connect(&a, &b).await.unwrap();
            raw.0
                .write_all(&wire::announce([1; 16], 1, 120).unwrap())
                .await
                .unwrap();
            raw.assert_closed().await;
        }
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn clipboard_refuses_invalid_replies_and_stale_grants() {
        for case in [
            "revoked",
            "changed",
            "gone",
            "expired",
            "switch",
            "wrong id",
            "nul",
            "utf8",
            "oversized",
            "locked",
        ] {
            let (a, b) = pair(DeviceKind::Personal).await;
            let (board, mut writes) = enable(&b);
            let mut raw = connect(&a, &b).await.unwrap();
            let id = [1; 16];
            raw.0
                .write_all(&wire::announce(id, 1, 1).unwrap())
                .await
                .unwrap();
            let (kind, data) = raw.read().await.unwrap();
            assert!(kind == 58 && data == id);
            let mut frame = wire::reply(id, Some("a")).unwrap();
            match case {
                "revoked" => {
                    b.dev
                        .trust()
                        .revoke(&a.key(), &b.dev.device.identity, 2)
                        .unwrap();
                }
                "changed" => board.local.lock().unwrap().0 += 1,
                "gone" => frame = wire::reply(id, None).unwrap(),
                "expired" => tokio::time::sleep(Duration::from_millis(1050)).await,
                "switch" => {
                    for on in [false, true] {
                        b.dev.device.set_universal_clipboard(&a.key(), on).unwrap();
                    }
                }
                "wrong id" => frame[16] = 2,
                "nul" => frame[32] = 0,
                "utf8" => frame[32] = 255,
                "oversized" => frame[12..16].copy_from_slice(&65553u32.to_be_bytes()),
                "locked" => {
                    b.service.set_clipboard_active(false);
                    b.service.set_clipboard_active(true);
                }
                _ => unreachable!(),
            }
            let _ = raw.0.write_all(&frame).await;
            raw.assert_closed().await;
            assert!(writes.try_recv().is_err(), "{case}");
        }
    }

    #[tokio::test]
    async fn clipboard_rejects_unsolicited_text_and_bad_announcements() {
        let (a, b) = pair(DeviceKind::Personal).await;
        let (_board, mut writes) = enable(&b);
        let good = wire::announce([1; 16], 1, 1).unwrap();
        for i in [5, 6, 15, 32, 37] {
            let mut raw = connect(&a, &b).await.unwrap();
            let mut bad = good.clone();
            bad[i] ^= 1;
            raw.0.write_all(&bad).await.unwrap();
            raw.assert_closed().await;
        }
        let mut raw = connect(&a, &b).await.unwrap();
        raw.0
            .write_all(&wire::reply([1; 16], Some("a")).unwrap())
            .await
            .unwrap();
        raw.assert_closed().await;
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn clipboard_old_listener_rejects_name_without_fallback() {
        let (a, b) = pair(DeviceKind::Personal).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (_board, _) = enable(&b);
        b.service.set_clipboard_peers([(a.key(), address)]);
        b.service.clipboard_copied(Some("a".into()), 7);
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let start = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp)
            .await
            .unwrap();
        assert_eq!(start.client_hello().server_name(), Some(clipboard::NAME));
        drop(start);
        assert!(
            tokio::time::timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err()
        );
    }
}
