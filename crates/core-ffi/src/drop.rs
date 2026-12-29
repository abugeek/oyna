//! Drop for the phones and the Mac app (task 29): start receiving, send, and
//! hear what to draw. The rules and the network live in `oyna-drop`.
//!
//! Every listener is called on a background thread and must not block it.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener as StdTcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use oyna_core as oc;
use oyna_drop as od;
use oyna_drop::scene;
use oyna_protocol::files::fs_unix::UnixFileSink;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::{Core, CoreError, DeviceKind, TrustedDevice, key32};

/// Commands on their way to the network. Motion stops early, so that a flick
/// or a cancel always fits.
const COMMANDS: usize = 64;
const KEPT_FREE: usize = 16;
/// Always the same, so a device that missed the news of a restart, as happens
/// on a weak Wi-Fi, still knocks at the right door.
const DROP_PORT: u16 = 5905;

/// Opens `port`, or any free one when another program has it.
fn drop_socket(port: u16) -> std::io::Result<StdTcpListener> {
    // The first two take IPv4 too; the last is for a system without IPv6.
    StdTcpListener::bind((Ipv6Addr::UNSPECIFIED, port))
        .or_else(|_| StdTcpListener::bind((Ipv6Addr::UNSPECIFIED, 0)))
        .or_else(|_| StdTcpListener::bind((Ipv4Addr::UNSPECIFIED, port)))
        .or_else(|_| StdTcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
}

fn runtime() -> Result<&'static Runtime, CoreError> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("oyna-drop")
                .enable_all()
                .build()
                .map_err(|error| tracing::error!(%error, "no runtime for Drop"))
                .ok()
        })
        .as_ref()
        .ok_or_else(|| CoreError::Internal("could not start the Drop runtime".into()))
}

/// Who this device takes files from: the "Receiving" row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropReceiving {
    Off,
    /// My Devices and Saved.
    Known,
    /// Everyone nearby for ten minutes, then `Known` again.
    Everyone,
}

impl From<DropReceiving> for od::Receiving {
    fn from(receiving: DropReceiving) -> Self {
        match receiving {
            DropReceiving::Off => Self::Off,
            DropReceiving::Known => Self::Known,
            DropReceiving::Everyone => Self::Everyone,
        }
    }
}

impl From<od::Receiving> for DropReceiving {
    fn from(receiving: od::Receiving) -> Self {
        match receiving {
            od::Receiving::Off => Self::Off,
            od::Receiving::Known => Self::Known,
            od::Receiving::Everyone => Self::Everyone,
        }
    }
}

/// The device at the other end.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropPeer {
    /// Proved by the connection; draw the emblem from it.
    pub public_key: Vec<u8>,
    /// For a stranger (`kind` is `None`) this is only what they call themselves.
    pub name: String,
    pub kind: Option<DeviceKind>,
}

impl From<od::DropPeer> for DropPeer {
    fn from(peer: od::DropPeer) -> Self {
        Self {
            public_key: peer.key.to_vec(),
            name: peer.name,
            kind: peer.kind.map(DeviceKind::from),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropContent {
    Files,
    Photos,
    Videos,
}

/// Where the photo is, for drawing only.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct DropMovement {
    /// How much of it has passed the edge, 0 to 1.
    pub through: f32,
    /// Sideways distance from the middle in phone widths, -1 to 1.
    pub offset: f32,
    /// Photo heights a second towards the other device.
    pub speed: f32,
}

impl From<od::DropMotion> for DropMovement {
    #[allow(clippy::cast_precision_loss)] // A speed is only for drawing.
    fn from(motion: od::DropMotion) -> Self {
        Self {
            through: f32::from(motion.through) / f32::from(u16::MAX),
            offset: (f32::from(motion.offset) / f32::from(i16::MAX)).max(-1.0),
            speed: motion.speed as f32 / 1000.0,
        }
    }
}

impl From<DropMovement> for od::DropMotion {
    // Float to integer casts stop at the limits, and NaN becomes 0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn from(movement: DropMovement) -> Self {
        Self {
            through: (movement.through * f32::from(u16::MAX)) as u16,
            offset: (movement.offset * f32::from(i16::MAX)) as i16,
            speed: (movement.speed * 1000.0) as i32,
        }
    }
}

/// One file in an offer.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropItem {
    pub name: String,
    pub size: u64,
    /// It could run something: show the usual warning.
    pub risky: bool,
}

/// Why a Drop ended without saving everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropEnd {
    SenderCancelled,
    Declined,
    NoAnswer,
    Refused,
    Failed,
}

impl From<od::ReceiveEnd> for DropEnd {
    fn from(end: od::ReceiveEnd) -> Self {
        match end {
            od::ReceiveEnd::SenderCancelled => Self::SenderCancelled,
            od::ReceiveEnd::Declined => Self::Declined,
            od::ReceiveEnd::NoAnswer => Self::NoAnswer,
            od::ReceiveEnd::Refused => Self::Refused,
            od::ReceiveEnd::Failed => Self::Failed,
        }
    }
}

/// What the receiving screen is told. A Drop that showed anything ends with
/// exactly one `Saved`, `Open` or `Ended`.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum DropEvent {
    Action {
        peer: DropPeer,
        code: u8,
    },
    /// The sender started the gesture.
    Near {
        peer: DropPeer,
        content: DropContent,
        count: u16,
        /// 16×16 RGB, row by row. Never from a stranger.
        grid: Option<Vec<u8>>,
    },
    /// The sender let go again.
    Gone,
    Moved {
        movement: DropMovement,
    },
    /// A small JPEG of the first item.
    Preview {
        jpeg: Vec<u8>,
    },
    /// With `ask`, nothing is saved until `answer`; otherwise it is on its way.
    Offer {
        peer: DropPeer,
        items: Vec<DropItem>,
        total_bytes: u64,
        ask: bool,
    },
    Progress {
        received: u64,
        total: u64,
    },
    /// Everything is in the folder, under these names.
    Saved {
        names: Vec<String>,
    },
    /// The sender wants to show its own screen here. Ask the person, then
    /// `answer`.
    Show {
        peer: DropPeer,
    },
    /// The person said yes to `Show`: open a normal session there now.
    Open {
        host: String,
        port: u16,
    },
    Ended {
        reason: DropEnd,
    },
}

impl From<od::ReceiveEvent> for DropEvent {
    fn from(event: od::ReceiveEvent) -> Self {
        match event {
            od::ReceiveEvent::Action { peer, code } => Self::Action {
                peer: peer.into(),
                code,
            },
            od::ReceiveEvent::Near {
                near: od::DropNear::Gone,
                ..
            } => Self::Gone,
            od::ReceiveEvent::Near {
                peer,
                near: od::DropNear::Here { kind, count, grid },
            } => Self::Near {
                peer: peer.into(),
                content: match kind {
                    od::DropKind::Files => DropContent::Files,
                    od::DropKind::Photos => DropContent::Photos,
                    od::DropKind::Videos => DropContent::Videos,
                },
                count,
                grid,
            },
            od::ReceiveEvent::Motion(motion) => Self::Moved {
                movement: motion.into(),
            },
            od::ReceiveEvent::Preview(jpeg) => Self::Preview { jpeg },
            od::ReceiveEvent::Offer {
                peer,
                items,
                total_bytes,
                ask,
            } => Self::Offer {
                peer: peer.into(),
                items: items
                    .into_iter()
                    .map(|item| DropItem {
                        name: item.name,
                        size: item.size,
                        risky: item.risk.is_some(),
                    })
                    .collect(),
                total_bytes,
                ask,
            },
            od::ReceiveEvent::Progress { received, total } => Self::Progress { received, total },
            od::ReceiveEvent::Saved(names) => Self::Saved { names },
            od::ReceiveEvent::Show(peer) => Self::Show { peer: peer.into() },
            od::ReceiveEvent::Open { host, port } => Self::Open { host, port },
            od::ReceiveEvent::Ended(end) => Self::Ended { reason: end.into() },
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait DropListener: Send + Sync {
    /// Something happened to the Drop `id`.
    fn on_drop(&self, id: u64, event: DropEvent);
    /// The network took the receiver away, as happens when a phone suspends the
    /// app. Start a new one.
    fn on_receiver_stopped(&self);
}

struct ReceiverApp {
    folder: PathBuf,
    listener: Arc<dyn DropListener>,
}

impl od::DropApp for ReceiverApp {
    fn open_sink(&self) -> Result<Box<dyn od::FileSink>, String> {
        let sink = UnixFileSink::open_in(&self.folder).map_err(|error| error.to_string())?;
        Ok(Box::new(sink))
    }

    fn on_event(&self, id: u64, event: od::ReceiveEvent) {
        self.listener.on_drop(id, event.into());
    }
}

/// What to put in the Bonjour service `_oyna-drop._tcp`.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropAdvertisement {
    pub service_name: String,
    pub txt: HashMap<String, String>,
}

/// A Bonjour record of a device that takes Drops, read back.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropSighting {
    /// Give it to `resolve_advertising_rid` to learn which device it is.
    pub rid: Vec<u8>,
    /// Set only while it is open to everyone nearby.
    pub open_name: Option<String>,
}

/// Reads a TXT record; `None` when it is not a device that takes Drops.
#[uniffi::export]
#[must_use]
#[allow(clippy::implicit_hasher)] // The bindings know one kind of map.
pub fn read_drop_advertisement(txt: HashMap<String, String>) -> Option<DropSighting> {
    let advert = oc::DropAdvert::from_txt(|key| txt.get(key).map(String::as_str))?;
    Some(DropSighting {
        rid: advert.rid.to_vec(),
        open_name: advert.open_name,
    })
}

/// Receives Drops until it is stopped or let go of.
#[derive(uniffi::Object)]
pub struct DropReceiver {
    core: Arc<Core>,
    service: Arc<od::DropService>,
    port: u16,
    task: AbortHandle,
}

impl std::fmt::Debug for DropReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropReceiver")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl Drop for DropReceiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[uniffi::export]
impl DropReceiver {
    /// The port to advertise.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn publish_shared(
        &self,
        public_key: Vec<u8>,
        mode: u8,
        name: String,
        data: Vec<u8>,
    ) -> Result<u8, CoreError> {
        self.service
            .publish_shared(key32(&public_key)?, mode, &name, data)
            .map_err(|error| CoreError::Session(error.to_string()))
    }

    #[must_use]
    pub fn claim_action(&self, id: u64) -> bool {
        self.service.claim_action(id)
    }

    /// Update the local state and percentage for personal devices.
    pub fn set_battery(&self, value: u16) {
        self.service.set_battery(value);
    }

    /// Starts as `Off`. Advertise again after a change.
    pub fn set_receiving(&self, receiving: DropReceiving) {
        // The person may have renamed this device since.
        self.service.set_name(&self.core.device_name());
        self.service.set_receiving(receiving.into());
    }

    #[must_use]
    pub fn receiving(&self) -> DropReceiving {
        self.service.receiving().into()
    }

    /// What to advertise now, or `None` while receiving is off. It changes at
    /// midnight UTC, with `set_receiving`, and when the ten minutes are over.
    #[must_use]
    pub fn advertisement(&self, platform_word: String) -> Option<DropAdvertisement> {
        let open_name = match self.service.receiving() {
            od::Receiving::Off => return None,
            od::Receiving::Known => None,
            od::Receiving::Everyone => Some(self.core.device_name()),
        };
        let key = self.core.identity.advertising_key();
        let advert = oc::DropAdvert {
            rid: key.rid_on(key.day(SystemTime::now())),
            open_name,
        };
        Some(DropAdvertisement {
            service_name: advert.label(&platform_word),
            txt: advert
                .txt()
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        })
    }

    /// The person's answer to an `Offer` that asked. Too late does nothing.
    pub fn answer(&self, id: u64, accept: bool) {
        self.service.answer(id, accept);
    }

    /// Stops one Drop and deletes its unfinished file.
    pub fn cancel(&self, id: u64) {
        self.service.cancel(id);
    }

    /// Stops receiving; a running Drop ends as `Failed`.
    pub fn stop(&self) {
        self.task.abort();
    }
}

/// A file to send.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropFile {
    /// The name it should get, which can differ from the path's.
    pub name: String,
    pub path: String,
}

/// Why nothing, or not everything, was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropFailure {
    /// Not reachable, not receiving, too old, or lost on the way.
    Unreachable,
    /// A file cannot be read, or cannot be sent at all.
    BadFiles,
    Cancelled,
    Declined,
    NotAllowed,
    Busy,
    TooLarge,
    NoSpace,
    Stopped,
}

impl From<&od::SendError> for DropFailure {
    fn from(error: &od::SendError) -> Self {
        match error {
            od::SendError::Connection(_) => Self::Unreachable,
            od::SendError::Plan(_) | od::SendError::Unreadable | od::SendError::BadName => {
                Self::BadFiles
            }
            od::SendError::Cancelled => Self::Cancelled,
            od::SendError::Declined => Self::Declined,
            od::SendError::NotAllowed => Self::NotAllowed,
            od::SendError::Busy => Self::Busy,
            od::SendError::TooLarge => Self::TooLarge,
            od::SendError::NoSpace => Self::NoSpace,
            od::SendError::Stopped => Self::Stopped,
        }
    }
}

/// What the sending screen is told. The last one is `Saved` or `Failed`.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropSendEvent {
    Connected { peer: DropPeer },
    Accepted,
    Progress { sent: u64, total: u64 },
    Saved { count: u16 },
    Failed { reason: DropFailure },
}

#[uniffi::export(with_foreign)]
pub trait DropSendListener: Send + Sync {
    fn on_send(&self, event: DropSendEvent);
}

/// One Drop on its way out. Letting go of it cancels it.
#[derive(Debug, uniffi::Object)]
pub struct DropSender {
    commands: mpsc::Sender<od::SendCommand>,
}

impl DropSender {
    fn command(&self, command: od::SendCommand) {
        if self.commands.try_send(command).is_err() {
            tracing::debug!("that Drop is already over");
        }
    }
}

#[uniffi::export]
impl DropSender {
    /// The gesture started. `grid` is 16×16 RGB, row by row.
    pub fn near(&self, content: DropContent, count: u16, grid: Option<Vec<u8>>) {
        self.command(od::SendCommand::Near(od::DropNear::Here {
            kind: match content {
                DropContent::Files => od::DropKind::Files,
                DropContent::Photos => od::DropKind::Photos,
                DropContent::Videos => od::DropKind::Videos,
            },
            count,
            grid,
        }));
    }

    /// The person pulled back, but still holds the photo.
    pub fn gone(&self) {
        self.command(od::SendCommand::Near(od::DropNear::Gone));
    }

    /// Call it for every frame. A late one is skipped.
    pub fn moved(&self, movement: DropMovement) {
        if self.commands.capacity() > KEPT_FREE {
            self.command(od::SendCommand::Motion(movement.into()));
        }
    }

    /// A JPEG of at most 64 KiB, about 640 pixels wide.
    pub fn preview(&self, jpeg: Vec<u8>) {
        self.command(od::SendCommand::Preview(jpeg));
    }

    /// The flick: offers the files.
    ///
    /// # Errors
    ///
    /// [`CoreError::InvalidArgument`] when one cannot be opened. Nothing is
    /// offered then, and the Drop is still in the hand.
    pub fn send(&self, files: Vec<DropFile>) -> Result<(), CoreError> {
        let sources = files
            .into_iter()
            .map(|file| {
                let bytes = File::open(&file.path)?;
                Ok(od::DropSource {
                    name: file.name,
                    size: bytes.metadata()?.len(),
                    bytes: Box::new(bytes),
                })
            })
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|error| CoreError::InvalidArgument(format!("a file: {error}")))?;
        self.command(od::SendCommand::Files(sources));
        Ok(())
    }

    /// Asks to open this device's own screen there, which it already serves on
    /// `port`. `Saved` with 0 files means the person said yes.
    pub fn show(&self, port: u16) {
        self.command(od::SendCommand::Show(port));
    }

    pub fn cancel(&self) {
        self.command(od::SendCommand::Cancel);
    }
}

impl Core {
    fn drop_device(&self) -> od::DropDevice {
        od::DropDevice {
            identity: Arc::clone(&self.identity),
            trust: Arc::clone(&self.trust),
            name: self.device_name(),
        }
    }
}

#[uniffi::export]
impl Core {
    /// One personal-device request. Run on a background worker.
    ///
    /// # Errors
    /// A refusal, unsupported device or network failure.
    pub fn read_shared(
        &self,
        host: String,
        port: u16,
        public_key: Vec<u8>,
        item: String,
    ) -> Result<Vec<u8>, CoreError> {
        runtime()?
            .block_on(od::read_shared(
                &self.drop_device(),
                (host.as_str(), port),
                key32(&public_key)?,
                &item,
            ))
            .map_err(|error| CoreError::Session(error.to_string()))
    }

    pub fn request_action(
        &self,
        host: String,
        port: u16,
        public_key: Vec<u8>,
        code: u8,
    ) -> Result<bool, CoreError> {
        runtime()?
            .block_on(od::request_action(
                &self.drop_device(),
                (host.as_str(), port),
                key32(&public_key)?,
                code,
            ))
            .map_err(|error| CoreError::Session(error.to_string()))
    }

    /// Synchronous call for a background worker.
    ///
    /// # Errors
    /// Reports an unavailable or untrusted personal device.
    pub fn read_battery(
        &self,
        host: String,
        port: u16,
        public_key: Vec<u8>,
    ) -> Result<u16, CoreError> {
        runtime()?
            .block_on(od::battery(
                &self.drop_device(),
                (host.as_str(), port),
                key32(&public_key)?,
            ))
            .map_err(|error| CoreError::Session(error.to_string()))
    }

    /// Gets ready to receive into `folder`, which is created when missing. It
    /// is `Off` until [`DropReceiver::set_receiving`].
    ///
    /// # Errors
    ///
    /// [`CoreError::Session`] when no port could be opened.
    pub fn start_drop_receiver(
        self: Arc<Self>,
        folder: String,
        listener: Arc<dyn DropListener>,
    ) -> Result<Arc<DropReceiver>, CoreError> {
        let runtime = runtime()?;
        // Not `block_on`: `on_receiver_stopped` runs on this runtime and may
        // well start the next receiver.
        let _entered = runtime.enter();
        let socket = drop_socket(DROP_PORT)
            .and_then(|socket| {
                socket.set_nonblocking(true)?;
                TcpListener::from_std(socket)
            })
            .map_err(|error| CoreError::Session(error.to_string()))?;
        let port = socket
            .local_addr()
            .map_err(|error| CoreError::Session(error.to_string()))?
            .port();
        let service = od::DropService::new(
            self.drop_device(),
            Arc::new(ReceiverApp {
                folder: PathBuf::from(folder),
                listener: Arc::clone(&listener),
            }),
        );
        let serving = Arc::clone(&service);
        let task = runtime.spawn(async move {
            if let Err(error) = serving.listen(socket).await {
                tracing::warn!(%error, "the Drop receiver stopped");
                listener.on_receiver_stopped();
            }
        });
        Ok(Arc::new(DropReceiver {
            core: self,
            service,
            port,
            task: task.abort_handle(),
        }))
    }

    /// Starts a Drop when the person picks a device, before the flick, so both
    /// screens can move together.
    ///
    /// `public_key` is the trusted device it must be. `None` sends to a
    /// stranger who is open to everyone nearby.
    ///
    /// # Errors
    ///
    /// [`CoreError::InvalidArgument`] for a key that is not 32 bytes. Anything
    /// later arrives as [`DropSendEvent::Failed`].
    pub fn start_drop(
        &self,
        host: String,
        port: u16,
        public_key: Option<Vec<u8>>,
        listener: Arc<dyn DropSendListener>,
    ) -> Result<Arc<DropSender>, CoreError> {
        let target = match public_key {
            Some(key) => od::DropTarget::Trusted(key32(&key)?),
            None => od::DropTarget::Nearby,
        };
        let device = self.drop_device();
        let (commands, receiver) = mpsc::channel(COMMANDS);
        runtime()?.spawn(async move {
            let told = Arc::clone(&listener);
            let result = od::send(
                &device,
                (host.as_str(), port),
                target,
                receiver,
                move |event| {
                    told.on_send(match event {
                        od::SendEvent::Connected(peer) => {
                            DropSendEvent::Connected { peer: peer.into() }
                        }
                        od::SendEvent::Accepted => DropSendEvent::Accepted,
                        od::SendEvent::Progress { sent, total } => {
                            DropSendEvent::Progress { sent, total }
                        }
                    });
                },
            )
            .await;
            listener.on_send(match result {
                Ok(count) => DropSendEvent::Saved { count },
                Err(error) => {
                    tracing::info!(%error, "a Drop was not sent");
                    DropSendEvent::Failed {
                        reason: DropFailure::from(&error),
                    }
                }
            });
        });
        Ok(Arc::new(DropSender { commands }))
    }

    /// Names the trusted device behind a scanned id. When nobody matches and a
    /// trusted device has never said how to recognise it, this asks the one at
    /// that address, which is remembered from then on. Blocks; not for the main
    /// thread.
    ///
    /// Call it for every id again whenever the trust list changed: a device
    /// that was a stranger a moment ago may be one of ours now.
    ///
    /// # Errors
    ///
    /// [`CoreError::InvalidArgument`] for a wrong id, [`CoreError::Trust`] when
    /// the trust list can't be read.
    pub fn identify_drop_device(
        &self,
        rid: Vec<u8>,
        host: String,
        port: u16,
    ) -> Result<DropIdentity, CoreError> {
        let known = |device| DropIdentity {
            device: Some(device),
            again: false,
        };
        if let Some(device) = self.resolve_advertising_rid(rid.clone())? {
            return Ok(known(device));
        }
        let Some(last) = self.may_meet(rid)? else {
            return Ok(DropIdentity::default());
        };
        match self.meet_drop_device(host, port) {
            Ok(peer) => Ok(self
                .trusted_devices()?
                .into_iter()
                .find(|device| device.public_key == peer.public_key)
                .map_or_else(DropIdentity::default, known)),
            Err(error) => {
                tracing::info!(%error, last, "an unknown device was not met");
                Ok(DropIdentity {
                    device: None,
                    again: !last,
                })
            }
        }
    }
}

/// Who is behind a scanned id.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct DropIdentity {
    /// `None` for a stranger, or a device that didn't answer.
    pub device: Option<TrustedDevice>,
    /// Try once more in a few seconds. Right after pairing, the other device may
    /// not have stored this one yet.
    pub again: bool,
}

/// Times one unknown id is asked who it is, for one state of the trust list.
const MEETINGS: u8 = 3;
/// Ids remembered at once. Anyone on the network can make them up.
const MAX_MEETINGS: usize = 256;

/// Which unknown ids were already asked, so strangers aren't asked for ever.
#[derive(Default)]
pub(crate) struct Meetings {
    /// Whom this device trusted then. A new one may be behind any id.
    trusted: BTreeSet<[u8; 32]>,
    tries: HashMap<Vec<u8>, u8>,
}

impl Core {
    /// Whether to ask who is behind `rid`, and then whether it is the last time.
    fn may_meet(&self, rid: Vec<u8>) -> Result<Option<bool>, CoreError> {
        let (trusted, unmet) = {
            let trust = self.lock_trust()?;
            let devices = trust.devices();
            (
                devices.iter().map(|device| device.public_key).collect(),
                devices
                    .iter()
                    .any(|device| trust.advertising_key_for(&device.public_key).is_none()),
            )
        };
        // Every change below is one step, so a poisoned state is still whole.
        let mut meetings = self.meetings.lock().unwrap_or_else(PoisonError::into_inner);
        if meetings.trusted != trusted || meetings.tries.len() >= MAX_MEETINGS {
            *meetings = Meetings {
                trusted,
                tries: HashMap::new(),
            };
        }
        if !unmet {
            return Ok(None);
        }
        let tries = meetings.tries.entry(rid).or_insert(0);
        if *tries >= MEETINGS {
            return Ok(None);
        }
        *tries += 1;
        Ok(Some(*tries == MEETINGS))
    }

    /// Learns which trusted device answers there, and swaps keys with it so it
    /// is recognised from now on.
    fn meet_drop_device(&self, host: String, port: u16) -> Result<DropPeer, CoreError> {
        let device = self.drop_device();
        let (sender, met) = std::sync::mpsc::sync_channel(1);
        runtime()?.spawn(async move {
            let result = od::meet(&device, (host.as_str(), port)).await;
            if sender.send(result).is_err() {
                tracing::debug!("nobody waited for the meeting");
            }
        });
        met.recv()
            .map_err(|_| CoreError::Internal("the meeting was dropped".into()))?
            .map(DropPeer::from)
            .map_err(|error| CoreError::Session(error.to_string()))
    }
}

// ---- which device is near ----

/// What this device broadcasts over Bluetooth, and for how long.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DropBeacon {
    /// The 16 bytes of a service UUID.
    pub uuid: Vec<u8>,
    pub seconds_left: u32,
}

/// Service UUIDs remembered at once, and for how long. Every reading of a
/// device repeats the same one, and working out whose it is costs a hash for
/// each trusted device.
const MOST_BEACONS: usize = 256;
const BEACON_MEMORY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Listening {
    near: od::near::Nearness,
    whose: HashMap<[u8; oc::BEACON_LEN], (Instant, Option<[u8; 32]>)>,
}

/// Names the nearest of the trusted devices from what Bluetooth hears. Make one
/// for each time the sending screen opens. It only suggests; the person sends.
#[derive(uniffi::Object)]
pub struct DropNearness {
    trust: Arc<Mutex<oc::TrustStore>>,
    began: Instant,
    listening: Mutex<Listening>,
}

impl std::fmt::Debug for DropNearness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropNearness").finish_non_exhaustive()
    }
}

impl DropNearness {
    fn lock(&self) -> MutexGuard<'_, Listening> {
        self.listening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn whose(&self, beacon: &[u8; oc::BEACON_LEN]) -> Option<[u8; 32]> {
        oc::lock_trust(&self.trust)
            .ok()?
            .device_for_beacon(beacon, SystemTime::now())
            .map(|device| device.public_key)
    }
}

#[uniffi::export]
impl DropNearness {
    /// One service UUID from the air, with its strength in dBm. Anything that
    /// isn't a trusted device's is ignored.
    pub fn heard(&self, uuid: Vec<u8>, dbm: i16) {
        let Ok(beacon) = <[u8; oc::BEACON_LEN]>::try_from(uuid) else {
            return;
        };
        if !oc::is_beacon(&beacon) {
            return;
        }
        let now = Instant::now();
        let mut listening = self.lock();
        listening
            .whose
            .retain(|_, (at, _)| now.duration_since(*at) < BEACON_MEMORY);
        let known = listening.whose.get(&beacon).map(|(_, device)| *device);
        let device = match known {
            Some(device) => device,
            // Somebody is filling the air with false ones.
            None if listening.whose.len() >= MOST_BEACONS => None,
            None => {
                let device = self.whose(&beacon);
                listening.whose.insert(beacon, (now, device));
                device
            }
        };
        if let Some(device) = device {
            let at = now.duration_since(self.began).as_secs_f64();
            listening.near.heard(device, dbm, at);
        }
    }

    /// The key of the nearest device among those `ready` to receive, or nothing
    /// while it isn't clear. Ask a few times a second.
    #[must_use]
    pub fn nearest(&self, ready: Vec<Vec<u8>>) -> Option<Vec<u8>> {
        let ready: Vec<[u8; 32]> = ready.iter().filter_map(|key| key32(key).ok()).collect();
        let at = self.began.elapsed().as_secs_f64();
        self.lock()
            .near
            .nearest(&ready, at)
            .map(|device| device.to_vec())
    }

    /// How strongly a device is heard, in dBm, for measuring.
    #[must_use]
    pub fn level(&self, key: Vec<u8>) -> Option<i16> {
        self.lock().near.level(&key32(&key).ok()?)
    }
}

#[uniffi::export]
impl Core {
    /// What to broadcast while this device takes files. Ask again when
    /// `seconds_left` is over.
    #[must_use]
    pub fn drop_beacon(&self) -> DropBeacon {
        let now = SystemTime::now();
        DropBeacon {
            uuid: oc::beacon_for_key(self.identity.advertising_key().as_bytes(), now).to_vec(),
            seconds_left: u32::try_from(oc::beacon_time_left(now)).unwrap_or(u32::MAX),
        }
    }

    #[must_use]
    pub fn drop_nearness(&self) -> Arc<DropNearness> {
        Arc::new(DropNearness {
            trust: Arc::clone(&self.trust),
            began: Instant::now(),
            listening: Mutex::default(),
        })
    }
}

// ---- the moment on screen ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropSide {
    Sender,
    Receiver,
}

impl From<DropSide> for scene::DropSide {
    fn from(side: DropSide) -> Self {
        match side {
            DropSide::Sender => Self::Sender,
            DropSide::Receiver => Self::Receiver,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropPhase {
    /// The other device is not here yet, or no longer.
    Apart,
    /// The photo can be pushed through.
    Together,
    Held,
    Flying,
    /// Sender: it is gone. Receiver: it is here.
    Landed,
}

impl From<scene::DropPhase> for DropPhase {
    fn from(phase: scene::DropPhase) -> Self {
        match phase {
            scene::DropPhase::Apart => Self::Apart,
            scene::DropPhase::Together => Self::Together,
            scene::DropPhase::Held => Self::Held,
            scene::DropPhase::Flying => Self::Flying,
            scene::DropPhase::Landed => Self::Landed,
        }
    }
}

/// Something to hear and feel, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DropCue {
    Tick,
    Meet,
    Part,
    Grab,
    /// The flick: call [`DropSender::send`] now.
    Send,
    Land,
    Saved,
    Back,
}

impl From<scene::DropCue> for DropCue {
    fn from(cue: scene::DropCue) -> Self {
        match cue {
            scene::DropCue::Tick => Self::Tick,
            scene::DropCue::Meet => Self::Meet,
            scene::DropCue::Part => Self::Part,
            scene::DropCue::Grab => Self::Grab,
            scene::DropCue::Send => Self::Send,
            scene::DropCue::Land => Self::Land,
            scene::DropCue::Saved => Self::Saved,
            scene::DropCue::Back => Self::Back,
        }
    }
}

impl From<DropCue> for scene::DropCue {
    fn from(cue: DropCue) -> Self {
        match cue {
            DropCue::Tick => Self::Tick,
            DropCue::Meet => Self::Meet,
            DropCue::Part => Self::Part,
            DropCue::Grab => Self::Grab,
            DropCue::Send => Self::Send,
            DropCue::Land => Self::Land,
            DropCue::Saved => Self::Saved,
            DropCue::Back => Self::Back,
        }
    }
}

/// What to draw, play and send for one frame.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DropFrame {
    /// 32 numbers for the shader, in the order of `scene::uniforms`.
    pub uniforms: Vec<f32>,
    pub phase: DropPhase,
    /// Letting go now sends it.
    pub would_send: bool,
    pub dim: f32,
    pub hum: f32,
    pub hum_rate: f32,
    pub cues: Vec<DropCue>,
    /// Pass it to [`DropSender::moved`].
    pub motion: Option<DropMovement>,
    /// Nothing moves: drawing can pause until something changes.
    pub still: bool,
}

/// One screen's half of the moment. Lengths are points from the top left.
#[derive(Debug, uniffi::Object)]
pub struct DropScene(Mutex<scene::DropScene>);

impl DropScene {
    fn lock(&self) -> MutexGuard<'_, scene::DropScene> {
        // Only a picture: draw on after a panic elsewhere.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[uniffi::export]
impl DropScene {
    /// `unit` is [`drop_unit_mm`] in points of this screen. `calm` is the
    /// system's Reduce Motion setting.
    #[uniffi::constructor]
    #[must_use]
    pub fn new(side: DropSide, width: f32, height: f32, unit: f32, calm: bool) -> Arc<Self> {
        let scene = scene::DropScene::new(side.into(), width, height, unit, calm);
        Arc::new(Self(Mutex::new(scene)))
    }

    pub fn resize(&self, width: f32, height: f32, unit: f32) {
        self.lock().resize(width, height, unit);
    }

    /// Width divided by height of the photo.
    pub fn set_aspect(&self, aspect: f32) {
        self.lock().set_aspect(aspect);
    }

    /// The other device is there, or gone before anything was sent.
    pub fn set_near(&self, near: bool) {
        self.lock().set_near(near);
    }

    /// Returns whether the finger took the photo. `time` is in seconds.
    pub fn touch_down(&self, x: f32, y: f32, time: f32) -> bool {
        self.lock().touch_down(x, y, time)
    }

    pub fn touch_move(&self, x: f32, y: f32, time: f32) {
        self.lock().touch_move(x, y, time);
    }

    /// `cancelled` is a touch the system took away.
    pub fn touch_up(&self, time: f32, cancelled: bool) {
        self.lock().touch_up(time, cancelled);
    }

    /// Sends without the gesture.
    pub fn send(&self) {
        self.lock().send();
    }

    pub fn peer_moved(&self, movement: DropMovement) {
        self.lock().peer_moved(scene::Movement {
            through: movement.through,
            offset: movement.offset,
            speed: movement.speed,
        });
    }

    /// The photo was let go and is accepted.
    pub fn offered(&self) {
        self.lock().offered();
    }

    /// The share of the data that is here, 0 to 1.
    pub fn set_received(&self, share: f32) {
        self.lock().set_received(share);
    }

    pub fn saved(&self) {
        self.lock().saved();
    }

    /// The photo goes back where it came from.
    pub fn failed(&self) {
        self.lock().failed();
    }

    /// Moves everything on by `dt` seconds.
    #[must_use]
    pub fn frame(&self, dt: f32) -> DropFrame {
        let mut scene = self.lock();
        let frame = scene.frame(dt);
        DropFrame {
            uniforms: scene.uniforms(&frame).to_vec(),
            phase: scene.phase().into(),
            would_send: scene.would_send(),
            dim: frame.dim,
            hum: frame.hum,
            hum_rate: frame.hum_rate,
            cues: frame.cues.into_iter().map(DropCue::from).collect(),
            motion: frame.motion.map(|motion| DropMovement {
                through: motion.through,
                offset: motion.offset,
                speed: motion.speed,
            }),
            still: frame.still,
        }
    }
}

/// The real length of the scene's `unit`.
#[uniffi::export]
#[must_use]
pub fn drop_unit_mm() -> f32 {
    scene::UNIT_MM
}

/// The shader for a [`DropFrame`]: `drop_vertex` and `drop_fragment`.
#[uniffi::export]
#[must_use]
pub fn drop_metal_shader() -> String {
    od::shader::metal()
}

/// The same for Android's `RuntimeShader`.
#[uniffi::export]
#[must_use]
pub fn drop_agsl_shader() -> String {
    od::shader::agsl()
}

/// What a cue sounds like: mono, 16 bits, little endian, 48 kHz. `None` when it
/// is only felt.
#[uniffi::export]
#[must_use]
pub fn drop_sound(cue: DropCue, side: DropSide) -> Option<Vec<u8>> {
    od::sound::sound(cue.into(), side.into()).map(|samples| pcm(&samples))
}

/// One second of the low hum, to be played in a loop.
#[uniffi::export]
#[must_use]
pub fn drop_hum() -> Vec<u8> {
    pcm(&od::sound::hum())
}

fn pcm(samples: &[i16]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use super::*;
    use crate::Platform;
    use crate::tests::device;

    struct Screen<T>(Mutex<Sender<T>>);

    impl DropListener for Screen<(u64, DropEvent)> {
        fn on_drop(&self, id: u64, event: DropEvent) {
            self.0.lock().unwrap().send((id, event)).ok();
        }
        fn on_receiver_stopped(&self) {}
    }

    impl DropSendListener for Screen<DropSendEvent> {
        fn on_send(&self, event: DropSendEvent) {
            self.0.lock().unwrap().send(event).ok();
        }
    }

    fn screen<T>() -> (Arc<Screen<T>>, Receiver<T>) {
        let (sender, events) = channel();
        (Arc::new(Screen(Mutex::new(sender))), events)
    }

    fn next<T>(events: &Receiver<T>) -> T {
        events.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn the_nearest_trusted_device_is_named_from_its_beacon() {
        let (iphone, _iphone_dir) = device("iPhone");
        let (honor, _honor_dir) = device("Honor");
        let (stranger, _stranger_dir) = device("Stranger");
        iphone
            .add_local_sibling(honor.public_key(), "Honor".into(), Platform::Android)
            .unwrap();
        iphone
            .store_advertising_key(honor.public_key(), honor.advertising_key())
            .unwrap();
        let ready = || vec![honor.public_key()];
        let beacon = honor.drop_beacon();
        assert!((1..=900).contains(&beacon.seconds_left));

        let near = iphone.drop_nearness();
        for _ in 0..8 {
            near.heard(beacon.uuid.clone(), -45);
            // Nearer, but nobody this device knows, and things that aren't ours.
            near.heard(stranger.drop_beacon().uuid, -30);
            near.heard(vec![0x18, 0x0f], -20);
            near.heard(vec![0; 16], -20);
        }
        assert_eq!(near.level(honor.public_key()), Some(-45));
        assert_eq!(near.level(stranger.public_key()), None);
        assert_eq!(near.lock().whose.len(), 2);
        assert_eq!(near.nearest(ready()), None);
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(near.nearest(ready()), Some(honor.public_key()));
        assert_eq!(near.nearest(vec![]), None);
    }

    #[test]
    fn a_phone_receives_a_real_file_from_another_of_my_devices() {
        let (iphone, iphone_dir) = device("iPhone");
        let (honor, honor_dir) = device("Honor");
        iphone
            .add_local_sibling(honor.public_key(), "Honor".into(), Platform::Android)
            .unwrap();
        honor
            .add_local_sibling(iphone.public_key(), "iPhone".into(), Platform::Ios)
            .unwrap();
        let photo = iphone_dir.path().join("IMG_1.HEIC");
        let bytes = vec![0xa5; 700_000];
        std::fs::write(&photo, &bytes).unwrap();
        let folder = honor_dir.path().join("received");

        let (shown, told) = screen();
        let receiver = Arc::clone(&honor)
            .start_drop_receiver(folder.to_string_lossy().into_owned(), shown)
            .unwrap();
        assert_eq!(receiver.receiving(), DropReceiving::Off);
        assert_eq!(receiver.advertisement("Phone".into()), None);
        receiver.set_receiving(DropReceiving::Known);
        let advert = receiver.advertisement("Phone".into()).unwrap();
        assert!(!format!("{advert:?}").contains("Honor"));
        let sighting = read_drop_advertisement(advert.txt).unwrap();
        assert_eq!(sighting.open_name, None);

        // Unknown until they meet, and then it has a name.
        let identify = |port| {
            iphone
                .identify_drop_device(sighting.rid.clone(), "127.0.0.1".into(), port)
                .unwrap()
        };
        let met = identify(receiver.port()).device.unwrap();
        assert_eq!(met.public_key, honor.public_key());
        // No need to ask again: port 1 answers nobody.
        assert_eq!(identify(1).device.unwrap().public_key, met.public_key);

        let (sending, sent) = screen();
        let sender = iphone
            .start_drop(
                "127.0.0.1".into(),
                receiver.port(),
                Some(met.public_key),
                sending,
            )
            .unwrap();
        sender.near(DropContent::Photos, 1, None);
        sender.moved(DropMovement {
            through: 0.5,
            offset: -0.25,
            speed: 2.0,
        });
        assert!(matches!(
            sender.send(vec![DropFile {
                name: "gone.jpg".into(),
                path: "/nowhere".into()
            }]),
            Err(CoreError::InvalidArgument(_))
        ));
        sender
            .send(vec![DropFile {
                name: "Photo.heic".into(),
                path: photo.to_string_lossy().into_owned(),
            }])
            .unwrap();

        assert!(matches!(next(&told).1, DropEvent::Near { count: 1, .. }));
        let DropEvent::Moved { movement } = next(&told).1 else {
            panic!("no movement");
        };
        assert!((movement.through - 0.5).abs() < 0.001);
        assert!((movement.offset + 0.25).abs() < 0.001);
        assert!(matches!(next(&told).1, DropEvent::Offer { ask: false, .. }));
        let names = loop {
            match next(&told).1 {
                DropEvent::Saved { names } => break names,
                DropEvent::Progress { .. } => {}
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(names, ["Photo.heic"]);
        let same = std::fs::read(folder.join("Photo.heic")).unwrap() == bytes;
        assert!(same);
        loop {
            match next(&sent) {
                DropSendEvent::Saved { count } => break assert_eq!(count, 1),
                DropSendEvent::Failed { reason } => panic!("{reason:?}"),
                _ => {}
            }
        }

        // Letting go of the receiver closes the port.
        let port = receiver.port();
        std::mem::drop(receiver);
        std::thread::sleep(Duration::from_millis(200));
        assert!(iphone.meet_drop_device("127.0.0.1".into(), port).is_err());
    }

    /// Both apps were open and had seen each other before they were paired.
    #[test]
    fn a_device_paired_while_both_are_open_is_recognised_without_a_restart() {
        let (mac, _mac_dir) = device("Mac");
        let (honor, honor_dir) = device("Honor");
        let (older, _older_dir) = device("Older");
        mac.add_local_sibling(older.public_key(), "Older".into(), Platform::Android)
            .unwrap();
        let (shown, _told) = screen();
        let receiver = Arc::clone(&honor)
            .start_drop_receiver(honor_dir.path().to_string_lossy().into_owned(), shown)
            .unwrap();
        receiver.set_receiving(DropReceiving::Known);
        let txt = receiver.advertisement("Phone".into()).unwrap().txt;
        let rid = read_drop_advertisement(txt).unwrap().rid;
        let look = || {
            mac.identify_drop_device(rid.clone(), "127.0.0.1".into(), receiver.port())
                .unwrap()
        };

        // A stranger, asked a few times and then left alone.
        let again: Vec<bool> = (0..4).map(|_| look().again).collect();
        assert_eq!(again, [true, true, false, false]);

        // The Mac stores the pairing a moment before the Honor does.
        mac.add_local_sibling(honor.public_key(), "Honor".into(), Platform::Android)
            .unwrap();
        let early = look();
        assert!(early.device.is_none() && early.again);
        honor
            .add_local_sibling(mac.public_key(), "Mac".into(), Platform::MacOs)
            .unwrap();
        assert_eq!(look().device.unwrap().public_key, honor.public_key());
    }

    #[test]
    fn a_restarted_receiver_keeps_its_port_unless_it_is_taken() {
        let port_of = |socket: &StdTcpListener| socket.local_addr().unwrap().port();
        let first = drop_socket(0).unwrap();
        let port = port_of(&first);
        assert_ne!(port_of(&drop_socket(port).unwrap()), port);
        drop(first);
        assert_eq!(port_of(&drop_socket(port).unwrap()), port);
    }

    #[test]
    fn a_name_is_advertised_only_while_open_to_everyone() {
        let (honor, dir) = device("Honor");
        let (shown, _received) = screen();
        let receiver = honor
            .start_drop_receiver(dir.path().to_string_lossy().into_owned(), shown)
            .unwrap();
        receiver.set_receiving(DropReceiving::Everyone);
        let advert = receiver.advertisement("Phone".into()).unwrap();
        assert_eq!(advert.service_name, "Honor");
        let sighting = read_drop_advertisement(advert.txt).unwrap();
        assert_eq!(sighting.open_name.as_deref(), Some("Honor"));
    }

    #[test]
    fn movement_outside_its_range_is_held_at_the_edge() {
        let motion = od::DropMotion::from(DropMovement {
            through: 7.0,
            offset: f32::NAN,
            speed: f32::INFINITY,
        });
        assert_eq!(
            (motion.through, motion.offset, motion.speed),
            (u16::MAX, 0, i32::MAX)
        );
    }
}
