//! Drop for the Windows shell (task 29): being found, finding this person's
//! other devices, receiving, sending, and asking to show this screen.
//!
//! The rules live in `oyna-drop` and the network in `oyna-bonjour-discovery`;
//! this keeps them running and hands the shell one kind of event. Receiving has
//! a port of its own, as on the Mac and the phones, so files arrive while
//! screen sharing is off.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oyna_bonjour_discovery::drop::{DropAdvertiser, DropSpot, DropWatcher};
use oyna_core::{DeviceKind, DropAdvert, Platform};
use oyna_device::DeviceRuntime;
use oyna_drop as od;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};

use crate::identity::{OynaIdentity, write_utf8_cstr};
use crate::strings::{c_string, fail, fail_message, read_string, user_data};
use crate::{
    OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE,
    OYNA_ERROR_NOT_CONNECTED, OYNA_OK,
};

/// Who this PC takes files from (`oyna_drop_set_receiving`).
pub const OYNA_DROP_OFF: i32 = 0;
/// My Devices and Saved.
pub const OYNA_DROP_KNOWN: i32 = 1;
/// Everyone nearby for ten minutes, then `OYNA_DROP_KNOWN` again.
pub const OYNA_DROP_EVERYONE: i32 = 2;

/// The devices that can take a Drop changed: read them with
/// `oyna_drop_ready_at`.
pub const OYNA_DROP_READY: i32 = 1;

/// A sender started the gesture: `peer`, `value` = content, `count`, and
/// `data` = 16x16 RGB or nothing.
pub const OYNA_DROP_NEAR: i32 = 10;
/// The sender let go again.
pub const OYNA_DROP_GONE: i32 = 11;
/// Where the photo is: `through`, `offset`, `speed`.
pub const OYNA_DROP_MOVED: i32 = 12;
/// `data` is a small JPEG of the first file.
pub const OYNA_DROP_PREVIEW: i32 = 13;
/// `peer` offers `count` files of `total` bytes, named in `text`. With `ask`,
/// nothing is saved until `oyna_drop_answer`.
pub const OYNA_DROP_OFFER: i32 = 14;
/// `done` of `total` bytes are here.
pub const OYNA_DROP_PROGRESS: i32 = 15;
/// Everything is in the folder, under the names in `text`.
pub const OYNA_DROP_SAVED: i32 = 16;
/// `peer` wants to show its own screen here. Ask, then `oyna_drop_answer`.
pub const OYNA_DROP_SHOW: i32 = 17;
/// The person said yes to `OYNA_DROP_SHOW`: open a session to `text`:`port`.
pub const OYNA_DROP_OPEN: i32 = 18;
/// Nothing more will come; `value` is an `OYNA_DROP_END_*`.
pub const OYNA_DROP_ENDED: i32 = 19;

/// A Drop from this PC reached `peer`.
pub const OYNA_DROP_CONNECTED: i32 = 30;
/// They said yes, or it needed no asking.
pub const OYNA_DROP_ACCEPTED: i32 = 31;
/// `done` of `total` bytes are there.
pub const OYNA_DROP_SENDING: i32 = 32;
/// `count` files are saved there; 0 is a yes to showing this screen.
pub const OYNA_DROP_SENT: i32 = 33;
/// It ended without that; `value` is an `OYNA_DROP_FAIL_*`.
pub const OYNA_DROP_FAILED: i32 = 34;

/// The sender pulled back or cancelled.
pub const OYNA_DROP_END_SENDER_CANCELLED: i32 = 0;
/// The person here said no or cancelled.
pub const OYNA_DROP_END_DECLINED: i32 = 1;
/// Nobody answered in time.
pub const OYNA_DROP_END_NO_ANSWER: i32 = 2;
/// The offer could not be taken.
pub const OYNA_DROP_END_REFUSED: i32 = 3;
/// The connection or the disk failed.
pub const OYNA_DROP_END_FAILED: i32 = 4;

/// Not reachable, not receiving, too old, or lost on the way.
pub const OYNA_DROP_FAIL_UNREACHABLE: i32 = 0;
/// A file cannot be read, or cannot be sent at all.
pub const OYNA_DROP_FAIL_BAD_FILES: i32 = 1;
/// Cancelled here.
pub const OYNA_DROP_FAIL_CANCELLED: i32 = 2;
/// The other person said no.
pub const OYNA_DROP_FAIL_DECLINED: i32 = 3;
/// The other device does not take files from this one.
pub const OYNA_DROP_FAIL_NOT_ALLOWED: i32 = 4;
/// The other device is receiving something else.
pub const OYNA_DROP_FAIL_BUSY: i32 = 5;
/// The other device does not take files this large.
pub const OYNA_DROP_FAIL_TOO_LARGE: i32 = 6;
/// The other device has no space.
pub const OYNA_DROP_FAIL_NO_SPACE: i32 = 7;
/// The other device stopped it.
pub const OYNA_DROP_FAIL_STOPPED: i32 = 8;

/// `OynaDropEvent.peer_kind` of someone this PC has not stored.
pub const OYNA_DROP_STRANGER: u8 = 2;

/// Commands on their way to the network. Motion stops early, so that a flick
/// or a cancel always fits.
const COMMANDS: usize = 64;
const KEPT_FREE: usize = 16;
const MAX_FILES: u32 = 256;
const MAX_PATH_BYTES: usize = 32_768;
/// A JPEG of a preview.
const MAX_PREVIEW: usize = 64 * 1024;
const GRID_BYTES: usize = 16 * 16 * 3;
const DAY: u64 = 86_400;
/// How soon a device that did not answer is asked again.
const LOOK_AGAIN: Duration = Duration::from_secs(3);

/// One thing that happened. Fields a kind does not name are zero or null, and
/// every pointer is valid only until the callback returns.
#[repr(C)]
#[derive(Debug)]
pub struct OynaDropEvent {
    /// Which Drop. Those from this PC and those to it are counted apart.
    pub id: u64,
    pub done: u64,
    pub total: u64,
    /// The key the other device proved, 32 bytes.
    pub peer_key: *const u8,
    /// For a stranger this is only what they call themselves.
    pub peer_name: *const c_char,
    /// File names, one on each line, or an address.
    pub text: *const c_char,
    pub data: *const u8,
    pub data_len: usize,
    pub kind: i32,
    pub value: i32,
    pub through: f32,
    pub offset: f32,
    pub speed: f32,
    pub count: u16,
    pub port: u16,
    /// 0 one of My Devices, 1 Saved, 2 a stranger.
    pub peer_kind: u8,
    pub ask: u8,
    /// One of the files could run something: show the usual warning.
    pub risky: u8,
    pub reserved: [u8; 5],
}

impl OynaDropEvent {
    fn new(id: u64, kind: i32) -> Self {
        Self {
            id,
            done: 0,
            total: 0,
            peer_key: ptr::null(),
            peer_name: ptr::null(),
            text: ptr::null(),
            data: ptr::null(),
            data_len: 0,
            kind,
            value: 0,
            through: 0.0,
            offset: 0.0,
            speed: 0.0,
            count: 0,
            port: 0,
            peer_kind: 0,
            ask: 0,
            risky: 0,
            reserved: [0; 5],
        }
    }
}

/// Called on a Rust thread for everything that happens; must not block.
pub type OynaDropCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const OynaDropEvent)>;

/// The shell's function and its pointer, as an integer so it can cross threads.
struct Ears {
    callback: unsafe extern "C" fn(*mut c_void, *const OynaDropEvent),
    user_data: usize,
}

impl Ears {
    fn tell(&self, event: &OynaDropEvent) {
        // SAFETY: the shell keeps the callback and its pointer valid until
        // `oyna_drop_free` returns, and `event` outlives the call.
        unsafe { (self.callback)(user_data(self.user_data), ptr::from_ref(event)) };
    }

    /// `fill` adds the fields that are no pointers; the strings live here.
    fn tell_of(
        &self,
        id: u64,
        kind: i32,
        peer: Option<&od::DropPeer>,
        text: &str,
        data: &[u8],
        fill: impl FnOnce(&mut OynaDropEvent),
    ) {
        let name: CString = c_string(peer.map_or("", |peer| peer.name.as_str()));
        let text = c_string(text);
        let mut event = OynaDropEvent::new(id, kind);
        if let Some(peer) = peer {
            event.peer_key = peer.key.as_ptr();
            event.peer_kind = kind_byte(peer.kind);
        }
        event.peer_name = name.as_ptr();
        event.text = text.as_ptr();
        if !data.is_empty() {
            event.data = data.as_ptr();
            event.data_len = data.len();
        }
        fill(&mut event);
        self.tell(&event);
    }
}

fn kind_byte(kind: Option<DeviceKind>) -> u8 {
    match kind {
        Some(DeviceKind::Personal) => 0,
        Some(_) => 1,
        None => OYNA_DROP_STRANGER,
    }
}

/// The receiving half: where files go and who hears of it.
struct App {
    folder: PathBuf,
    ears: Arc<Ears>,
}

impl od::DropApp for App {
    fn open_sink(&self) -> Result<Box<dyn od::FileSink>, String> {
        open_sink(&self.folder)
    }

    fn on_event(&self, id: u64, event: od::ReceiveEvent) {
        let ears = &self.ears;
        match event {
            od::ReceiveEvent::Near {
                near: od::DropNear::Gone,
                ..
            } => ears.tell(&OynaDropEvent::new(id, OYNA_DROP_GONE)),
            od::ReceiveEvent::Near {
                peer,
                near: od::DropNear::Here { kind, count, grid },
            } => ears.tell_of(
                id,
                OYNA_DROP_NEAR,
                Some(&peer),
                "",
                &grid.unwrap_or_default(),
                |event| {
                    event.value = match kind {
                        od::DropKind::Files => 0,
                        od::DropKind::Photos => 1,
                        od::DropKind::Videos => 2,
                    };
                    event.count = count;
                },
            ),
            od::ReceiveEvent::Motion(motion) => {
                let mut event = OynaDropEvent::new(id, OYNA_DROP_MOVED);
                (event.through, event.offset, event.speed) = from_motion(motion);
                ears.tell(&event);
            }
            od::ReceiveEvent::Preview(jpeg) => {
                ears.tell_of(id, OYNA_DROP_PREVIEW, None, "", &jpeg, |_| {});
            }
            od::ReceiveEvent::Offer {
                peer,
                items,
                total_bytes,
                ask,
            } => {
                let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
                ears.tell_of(
                    id,
                    OYNA_DROP_OFFER,
                    Some(&peer),
                    &names.join("\n"),
                    &[],
                    |event| {
                        event.count = u16::try_from(items.len()).unwrap_or(u16::MAX);
                        event.total = total_bytes;
                        event.ask = u8::from(ask);
                        event.risky = u8::from(items.iter().any(|item| item.risk.is_some()));
                    },
                );
            }
            od::ReceiveEvent::Progress { received, total } => {
                let mut event = OynaDropEvent::new(id, OYNA_DROP_PROGRESS);
                (event.done, event.total) = (received, total);
                ears.tell(&event);
            }
            od::ReceiveEvent::Saved(names) => {
                ears.tell_of(id, OYNA_DROP_SAVED, None, &names.join("\n"), &[], |event| {
                    event.count = u16::try_from(names.len()).unwrap_or(u16::MAX);
                });
            }
            od::ReceiveEvent::Show(peer) => {
                ears.tell_of(id, OYNA_DROP_SHOW, Some(&peer), "", &[], |_| {});
            }
            od::ReceiveEvent::Open { host, port } => {
                ears.tell_of(id, OYNA_DROP_OPEN, None, &host, &[], |event| {
                    event.port = port;
                });
            }
            od::ReceiveEvent::Action { peer, code } => {
                crate::drops::prompt(id, &peer.name, code);
            }
            od::ReceiveEvent::Ended(end) => {
                let mut event = OynaDropEvent::new(id, OYNA_DROP_ENDED);
                event.value = match end {
                    od::ReceiveEnd::SenderCancelled => OYNA_DROP_END_SENDER_CANCELLED,
                    od::ReceiveEnd::Declined => OYNA_DROP_END_DECLINED,
                    od::ReceiveEnd::NoAnswer => OYNA_DROP_END_NO_ANSWER,
                    od::ReceiveEnd::Refused => OYNA_DROP_END_REFUSED,
                    od::ReceiveEnd::Failed => OYNA_DROP_END_FAILED,
                };
                ears.tell(&event);
            }
        }
    }
}

#[cfg(windows)]
fn open_sink(folder: &Path) -> Result<Box<dyn od::FileSink>, String> {
    oyna_windows_host::files::WindowsFileSink::open_in(folder)
        .map(|sink| Box::new(sink) as Box<dyn od::FileSink>)
        .map_err(|error| error.to_string())
}

/// For the tests on other systems.
#[cfg(unix)]
fn open_sink(folder: &Path) -> Result<Box<dyn od::FileSink>, String> {
    oyna_protocol::files::fs_unix::UnixFileSink::open_in(folder)
        .map(|sink| Box::new(sink) as Box<dyn od::FileSink>)
        .map_err(|error| error.to_string())
}

#[allow(clippy::cast_precision_loss)] // A speed is only for drawing.
fn from_motion(motion: od::DropMotion) -> (f32, f32, f32) {
    (
        f32::from(motion.through) / f32::from(u16::MAX),
        (f32::from(motion.offset) / f32::from(i16::MAX)).max(-1.0),
        motion.speed as f32 / 1000.0,
    )
}

// Float to integer casts stop at the limits, and NaN becomes 0.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_motion(through: f32, offset: f32, speed: f32) -> od::DropMotion {
    od::DropMotion {
        through: (through * f32::from(u16::MAX)) as u16,
        offset: (offset * f32::from(i16::MAX)) as i16,
        speed: (speed * 1000.0) as i32,
    }
}

fn failure(error: &od::SendError) -> i32 {
    match error {
        od::SendError::Connection(_) => OYNA_DROP_FAIL_UNREACHABLE,
        od::SendError::Plan(_) | od::SendError::Unreadable | od::SendError::BadName => {
            OYNA_DROP_FAIL_BAD_FILES
        }
        od::SendError::Cancelled => OYNA_DROP_FAIL_CANCELLED,
        od::SendError::Declined => OYNA_DROP_FAIL_DECLINED,
        od::SendError::NotAllowed => OYNA_DROP_FAIL_NOT_ALLOWED,
        od::SendError::Busy => OYNA_DROP_FAIL_BUSY,
        od::SendError::TooLarge => OYNA_DROP_FAIL_TOO_LARGE,
        od::SendError::NoSpace => OYNA_DROP_FAIL_NO_SPACE,
        od::SendError::Stopped => OYNA_DROP_FAIL_STOPPED,
    }
}

/// A device this PC knows that takes files, or a screen, right now.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ready {
    key: od::Key,
    name: String,
    platform: Platform,
    kind: DeviceKind,
    host: String,
    port: u16,
}

/// What the thread that watches the network is told.
enum News {
    Spots(Vec<DropSpot>),
    /// Say again who this device is: it receives or not, has a new port or a
    /// new name.
    Advertise,
    /// The trust list may have changed.
    Refresh,
    Stop,
}

pub(super) struct Shared {
    device: Arc<DeviceRuntime>,
    pub(super) service: Arc<od::DropService>,
    ears: Arc<Ears>,
    port: AtomicU16,
    ready: Mutex<Vec<Ready>>,
    nearness: Mutex<od::NearestDevice>,
    senders: Mutex<HashMap<u64, mpsc::Sender<od::SendCommand>>>,
    next_id: AtomicU64,
}

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    // Each of these is replaced or changed in one step, so it is always whole.
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub(super) fn targets(&self) -> crate::drops::Targets {
        lock(&self.ready)
            .iter()
            .filter_map(|peer| {
                let addr = std::net::SocketAddr::new(peer.host.parse().ok()?, peer.port);
                let hex = peer.key.iter().fold(String::with_capacity(64), |mut s, b| {
                    use std::fmt::Write;
                    let _ = write!(s, "{b:02X}");
                    s
                });
                Some((hex, (peer.key, addr)))
            })
            .collect()
    }

    pub(super) fn drop_device(&self) -> od::DropDevice {
        drop_device(&self.device)
    }

    fn command(&self, id: u64, command: od::SendCommand) -> i32 {
        let sent = lock(&self.senders)
            .get(&id)
            .is_some_and(|sender| sender.try_send(command).is_ok());
        if sent {
            OYNA_OK
        } else {
            fail_message(OYNA_ERROR_NOT_CONNECTED, "that Drop is already over")
        }
    }
}

fn drop_device(device: &DeviceRuntime) -> od::DropDevice {
    od::DropDevice {
        identity: Arc::clone(device.identity()),
        trust: Arc::clone(device.trust()),
        name: device.device_name(),
    }
}

/// Drop on this PC. Opaque to C#.
pub struct OynaDrop {
    clipboard: Arc<ClipboardBridge>,
    shared: Arc<Shared>,
    news: Sender<News>,
    network: Option<JoinHandle<()>>,
    /// Ends a wait for another device, so stopping is quick.
    stop: watch::Sender<bool>,
    /// Held until the end so everything on it stops with this.
    runtime: Option<Runtime>,
}

impl std::fmt::Debug for OynaDrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OynaDrop")
            .field("service", &self.shared.service)
            .finish_non_exhaustive()
    }
}

impl OynaDrop {
    /// `look` is false only in tests, which must not meet each other on the
    /// real network.
    fn start(
        device: Arc<DeviceRuntime>,
        folder: PathBuf,
        ears: Ears,
        look: bool,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("oyna-drop")
            .enable_all()
            .build()
            .map_err(|error| format!("no runtime for Drop: {error}"))?;
        let ears = Arc::new(ears);
        let service = od::DropService::new(
            drop_device(&device),
            Arc::new(App {
                folder,
                ears: Arc::clone(&ears),
            }),
        );
        let nearness = od::NearestDevice::new(Arc::clone(device.trust()));
        let shared = Arc::new(Shared {
            device,
            service,
            ears,
            port: AtomicU16::new(0),
            ready: Mutex::default(),
            nearness: Mutex::new(nearness),
            senders: Mutex::default(),
            next_id: AtomicU64::new(1),
        });
        if look {
            runtime.spawn_blocking(crate::drop_stage::warm_up);
        }
        let (news, told) = channel();
        runtime.spawn(receive(Arc::clone(&shared), news.clone()));
        let (stop, stopped) = watch::channel(false);
        let network = Network {
            shared: Arc::clone(&shared),
            runtime: runtime.handle().clone(),
            stopped,
            meetings: od::Meetings::default(),
        };
        let network = {
            let news = news.clone();
            std::thread::Builder::new()
                .name("oyna-drop-network".to_owned())
                .spawn(move || {
                    if look {
                        network.watch(news, &told);
                    } else {
                        while !matches!(told.recv(), Ok(News::Stop) | Err(_)) {}
                    }
                })
                .map_err(|error| format!("no thread for Drop: {error}"))?
        };
        Ok(Self {
            shared,
            news,
            clipboard: Arc::default(),
            network: Some(network),
            stop,
            runtime: Some(runtime),
        })
    }

    fn say(&self, news: News) {
        if self.news.send(news).is_err() {
            tracing::warn!("Drop no longer watches the network");
        }
    }

    fn send(&self, key: od::Key) -> Result<u64, String> {
        let Some(ready) = lock(&self.shared.ready)
            .iter()
            .find(|ready| ready.key == key)
            .cloned()
        else {
            return Err("that device is not ready".to_owned());
        };
        let runtime = self.runtime.as_ref().ok_or("Drop has stopped")?;
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (commands, receiver) = mpsc::channel(COMMANDS);
        lock(&self.shared.senders).insert(id, commands);
        let shared = Arc::clone(&self.shared);
        runtime.spawn(async move {
            let device = shared.drop_device();
            let ears = Arc::clone(&shared.ears);
            let result = od::send(
                &device,
                (ready.host.as_str(), ready.port),
                od::DropTarget::Trusted(ready.key),
                receiver,
                move |event| match event {
                    od::SendEvent::Connected(peer) => {
                        ears.tell_of(id, OYNA_DROP_CONNECTED, Some(&peer), "", &[], |_| {});
                    }
                    od::SendEvent::Accepted => {
                        ears.tell(&OynaDropEvent::new(id, OYNA_DROP_ACCEPTED));
                    }
                    od::SendEvent::Progress { sent, total } => {
                        let mut event = OynaDropEvent::new(id, OYNA_DROP_SENDING);
                        (event.done, event.total) = (sent, total);
                        ears.tell(&event);
                    }
                },
            )
            .await;
            lock(&shared.senders).remove(&id);
            let mut last = OynaDropEvent::new(id, OYNA_DROP_SENT);
            match result {
                Ok(count) => last.count = count,
                Err(error) => {
                    tracing::info!(%error, "a Drop was not sent");
                    (last.kind, last.value) = (OYNA_DROP_FAILED, failure(&error));
                }
            }
            shared.ears.tell(&last);
        });
        Ok(id)
    }
}

impl Drop for OynaDrop {
    fn drop(&mut self) {
        self.shared.service.set_clipboard_active(false);
        *lock(&self.clipboard.0) = None;
        self.stop.send_replace(true);
        self.say(News::Stop);
        if let Some(network) = self.network.take()
            && network.join().is_err()
        {
            tracing::warn!("the Drop network thread panicked");
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

/// Listens until the end, and again when the system took the port away, as it
/// can when the PC sleeps.
async fn receive(shared: Arc<Shared>, news: Sender<News>) {
    loop {
        let socket = od::drop_socket(od::DROP_PORT).and_then(|socket| {
            socket.set_nonblocking(true)?;
            tokio::net::TcpListener::from_std(socket)
        });
        match socket.and_then(|socket| Ok((socket.local_addr()?.port(), socket))) {
            Ok((port, socket)) => {
                shared.port.store(port, Ordering::Release);
                if news.send(News::Advertise).is_err() {
                    return;
                }
                if let Err(error) = Arc::clone(&shared.service).listen(socket).await {
                    tracing::warn!(%error, "the Drop receiver stopped");
                }
            }
            Err(error) => tracing::warn!(%error, "no port for Drop"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Says who this device is and names the others, one thing at a time, on a
/// thread of its own.
struct Network {
    shared: Arc<Shared>,
    runtime: tokio::runtime::Handle,
    stopped: watch::Receiver<bool>,
    meetings: od::Meetings,
}

impl Network {
    fn watch(self, news: Sender<News>, told: &Receiver<News>) {
        let watcher = DropWatcher::start(move |spots| {
            if news.send(News::Spots(spots)).is_err() {
                tracing::debug!("Drop stopped while a device was found");
            }
        });
        if let Err(error) = &watcher {
            tracing::warn!(%error, "cannot look for devices that take Drops");
        }
        let mut spots = Vec::new();
        let mut advertiser: Option<DropAdvertiser> = None;
        let mut look_again = false;
        loop {
            // The id changes at midnight UTC.
            let wait = if look_again {
                LOOK_AGAIN
            } else {
                Duration::from_secs(DAY - seconds_now() % DAY + 1)
            };
            match told.recv_timeout(wait) {
                Ok(News::Spots(found)) => spots = found,
                Ok(News::Refresh) => {}
                Err(RecvTimeoutError::Timeout) if look_again => {}
                Ok(News::Advertise) | Err(RecvTimeoutError::Timeout) => {
                    // The old one says goodbye before the new one speaks.
                    drop(advertiser.take());
                    advertiser = advertise(&self.shared);
                }
                Ok(News::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
            look_again = self.resolve(&spots);
        }
    }

    /// Names the devices behind the changing ids. Returns whether to try again
    /// soon.
    fn resolve(&self, spots: &[DropSpot]) -> bool {
        let shared = &self.shared;
        let device = shared.drop_device();
        let own = *device.identity.advertising_key().as_bytes();
        let mut again = false;
        let mut ready: Vec<Ready> = Vec::new();
        for spot in spots {
            if oyna_core::rid_matches(&own, &spot.advert.rid, SystemTime::now()) {
                continue;
            }
            let mut stopped = self.stopped.clone();
            let found = self.runtime.block_on(async {
                tokio::select! {
                    found = self.meetings.identify(&device, spot.advert.rid, (spot.ip, spot.port)) => Some(found),
                    _ = stopped.wait_for(|stop| *stop) => None,
                }
            });
            let found = match found {
                Some(Ok(found)) => found,
                Some(Err(error)) => {
                    tracing::warn!(%error, "cannot tell whose device that is");
                    continue;
                }
                None => return false,
            };
            again |= found.again;
            if let Some(known) = found.device {
                ready.retain(|other| other.key != known.public_key);
                ready.push(Ready {
                    key: known.public_key,
                    name: known.display_name().to_owned(),
                    platform: known.platform,
                    kind: known.kind,
                    host: spot.ip.to_string(),
                    port: spot.port,
                });
            }
        }
        ready.sort_by_cached_key(|ready| (ready.name.to_lowercase(), ready.key));
        let changed = {
            let mut now = lock(&shared.ready);
            let changed = *now != ready;
            *now = ready;
            changed
        };
        if changed {
            shared
                .service
                .set_clipboard_peers(shared.targets().into_values());
            shared.ears.tell(&OynaDropEvent::new(0, OYNA_DROP_READY));
        }
        again
    }
}

fn seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn advertise(shared: &Shared) -> Option<DropAdvertiser> {
    let port = shared.port.load(Ordering::Acquire);
    let open_name = match shared.service.receiving() {
        od::Receiving::Off => return None,
        od::Receiving::Known => None,
        od::Receiving::Everyone => Some(shared.device.device_name()),
    };
    if port == 0 {
        return None;
    }
    let key = shared.device.identity().advertising_key();
    let advert = DropAdvert {
        rid: key.rid_on(key.day(SystemTime::now())),
        open_name,
    };
    DropAdvertiser::register(port, &advert, "Windows")
        .inspect_err(|error| tracing::warn!(%error, "cannot tell others about Drop"))
        .ok()
}

/// The live handle, or the error to return.
///
/// # Safety
///
/// `drop` must be null or a live handle for as long as the result is used.
unsafe fn handle<'a>(drop: *const OynaDrop) -> Result<&'a OynaDrop, i32> {
    // SAFETY: null or live, per this function's contract.
    unsafe { drop.as_ref() }
        .ok_or_else(|| fail_message(OYNA_ERROR_INVALID_ARGUMENT, "drop is required"))
}

/// # Safety
///
/// `key` must be null or point to 32 readable bytes.
unsafe fn read_key(key: *const u8) -> Result<od::Key, i32> {
    if key.is_null() {
        return Err(fail_message(OYNA_ERROR_INVALID_ARGUMENT, "key is required"));
    }
    // SAFETY: 32 readable bytes, per this function's contract.
    Ok(unsafe { key.cast::<od::Key>().read_unaligned() })
}

/// Gets ready to receive into `folder` and starts looking for other devices.
/// Receiving is off until `oyna_drop_set_receiving`.
///
/// # Safety
///
/// `identity` must be a live handle; `folder` a NUL-terminated UTF-8 path.
/// `callback` and `user_data` must stay valid until [`oyna_drop_free`] returns.
/// `out_error` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_start(
    identity: *const OynaIdentity,
    folder: *const c_char,
    callback: OynaDropCallback,
    callback_data: *mut c_void,
    out_error: *mut i32,
) -> *mut OynaDrop {
    let refuse = |code, message: &str| {
        // SAFETY: `out_error` is null or writable, per the contract.
        unsafe { fail(code, message, out_error) };
        ptr::null_mut()
    };
    // SAFETY: null or live, per the contract.
    let (Some(identity), Some(callback)) = (unsafe { identity.as_ref() }, callback) else {
        return refuse(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity and callback are required",
        );
    };
    // SAFETY: null or NUL-terminated, per the contract.
    let folder = match unsafe { read_string(folder, MAX_PATH_BYTES, "folder") } {
        Ok(folder) if !folder.trim().is_empty() => PathBuf::from(folder),
        Ok(_) => return refuse(OYNA_ERROR_INVALID_ARGUMENT, "folder must not be empty"),
        Err(message) => return refuse(OYNA_ERROR_INVALID_ARGUMENT, &message),
    };
    let ears = Ears {
        callback,
        user_data: callback_data.expose_provenance(),
    };
    match OynaDrop::start(Arc::clone(&identity.runtime), folder, ears, true) {
        Ok(started) => {
            if let Some(runtime) = &started.runtime {
                crate::drops::attach(&started.shared, runtime);
            }
            Box::into_raw(Box::new(started))
        }
        Err(message) => refuse(OYNA_ERROR_INTERNAL, &message),
    }
}

/// Stops everything; running Drops are lost. No callback runs after it returns.
/// It can take a few seconds and must not be called from the callback.
///
/// # Safety
///
/// `drop` must be null or a live handle, which this frees.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_free(drop: *mut OynaDrop) {
    if !drop.is_null() {
        // SAFETY: this is the live handle being freed by the caller.
        crate::drops::detach(unsafe { &(*drop).shared });
        // SAFETY: made by `Box::into_raw` in start and freed only here.
        std::mem::drop(unsafe { Box::from_raw(drop) });
    }
}

/// Changes who may send to this PC: one of `OYNA_DROP_OFF`, `_KNOWN` and
/// `_EVERYONE`.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_set_receiving(drop: *const OynaDrop, receiving: i32) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    let receiving = match receiving {
        OYNA_DROP_OFF => od::Receiving::Off,
        OYNA_DROP_KNOWN => od::Receiving::Known,
        OYNA_DROP_EVERYONE => od::Receiving::Everyone,
        _ => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "no such receiving"),
    };
    // The person may have renamed this PC since.
    drop.shared
        .service
        .set_name(&drop.shared.device.device_name());
    drop.shared.service.set_receiving(receiving);
    drop.say(News::Advertise);
    OYNA_OK
}

pub type OynaClipboardLocal = Option<unsafe extern "C" fn(*mut c_void, *mut u64, *mut u64) -> i32>;
pub type OynaClipboardWrite =
    Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, u64, *const u8) -> i32>;

#[derive(Default)]
struct ClipboardBridge(Mutex<Option<(OynaClipboardLocal, OynaClipboardWrite, usize)>>);
impl od::clipboard::Listener for ClipboardBridge {
    fn local(&self) -> (u64, Option<u64>) {
        let guard = lock(&self.0);
        let Some((Some(local), _, data)) = *guard else {
            return (0, None);
        };
        let (mut token, mut age) = (0, 0);
        // SAFETY: free drains this guard before releasing callback storage.
        let known = unsafe { local(user_data(data), &raw mut token, &raw mut age) };
        (token, (known == 1).then_some(age))
    }
    fn write(&self, text: String, expected_token: u64, source_key: od::Key) -> bool {
        let guard = lock(&self.0);
        let Some((_, Some(write), data)) = *guard else {
            return false;
        };
        // SAFETY: both buffers and the callback guard live through this call.
        unsafe {
            write(
                user_data(data),
                text.as_ptr(),
                text.len(),
                expected_token,
                source_key.as_ptr(),
            ) == 1
        }
    }
}

/// # Safety
/// Pass a live handle. Callbacks and context must remain valid through free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_clipboard_start(
    drop: *const OynaDrop,
    local: OynaClipboardLocal,
    write: OynaClipboardWrite,
    data: *mut c_void,
) -> i32 {
    // SAFETY: handle lifetime per contract.
    let d = match unsafe { handle(drop) } {
        Ok(d) => d,
        Err(e) => return e,
    };
    if local.is_none() || write.is_none() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "clipboard callbacks required");
    }
    d.shared.service.start_clipboard(d.clipboard.clone());
    *lock(&d.clipboard.0) = Some((local, write, data.expose_provenance()));
    OYNA_OK
}

/// # Safety
/// Pass a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_clipboard_set_active(drop: *const OynaDrop, active: i32) -> i32 {
    // SAFETY: handle lifetime per contract.
    let d = match unsafe { handle(drop) } {
        Ok(d) => d,
        Err(e) => return e,
    };
    if !matches!(active, 0 | 1) {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "invalid active flag");
    }
    d.shared.service.set_clipboard_active(active == 1);
    OYNA_OK
}

/// # Safety
/// Pass a live handle and null or len readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_clipboard_copied(
    drop: *const OynaDrop,
    text: *const u8,
    len: usize,
    token: u64,
) -> i32 {
    // SAFETY: handle lifetime per contract.
    let d = match unsafe { handle(drop) } {
        Ok(d) => d,
        Err(e) => return e,
    };
    let Some(rt) = &d.runtime else {
        return OYNA_ERROR_NOT_AVAILABLE;
    };
    let _entered = rt.enter();
    let value = if text.is_null() || len > oyna_protocol::CLIPBOARD_LIMIT {
        None
    } else {
        // SAFETY: non-null, bounded, readable per contract.
        let bytes = unsafe { std::slice::from_raw_parts(text, len) };
        std::str::from_utf8(bytes)
            .ok()
            .filter(|t| oyna_protocol::universal_clipboard::valid(t))
    };
    d.shared
        .service
        .clipboard_copied(value.map(str::to_owned), token);
    if value.is_none() && (!text.is_null() || len != 0) {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "invalid clipboard input");
    }
    OYNA_OK
}

/// # Safety
/// Pass a live handle and 32 readable key bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_universal_clipboard(
    drop: *const OynaDrop,
    key: *const u8,
) -> i32 {
    // SAFETY: handle and key per contract.
    let (d, key) = match unsafe { handle(drop).and_then(|d| read_key(key).map(|key| (d, key))) } {
        Ok(v) => v,
        Err(e) => return -e,
    };
    d.shared
        .drop_device()
        .universal_clipboard(&key)
        .map_or_else(
            |_| -fail_message(OYNA_ERROR_NOT_AVAILABLE, "clipboard unavailable"),
            i32::from,
        )
}

/// # Safety
/// Pass a live handle and 32 readable key bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_set_universal_clipboard(
    drop: *const OynaDrop,
    key: *const u8,
    on: i32,
) -> i32 {
    // SAFETY: handle and key per contract.
    let (d, key) = match unsafe { handle(drop).and_then(|d| read_key(key).map(|key| (d, key))) } {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !matches!(on, 0 | 1) {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "invalid clipboard switch");
    }
    d.shared
        .drop_device()
        .set_universal_clipboard(&key, on == 1)
        .map_or_else(
            |_| fail_message(OYNA_ERROR_NOT_AVAILABLE, "clipboard unavailable"),
            |()| OYNA_OK,
        )
}

/// The person added, renamed or removed a device: look again who is there.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_refresh(drop: *const OynaDrop) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        Ok(drop) => {
            drop.say(News::Refresh);
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// The device at `index` among those that take a Drop now, by name. Returns
/// `OYNA_ERROR_NOT_AVAILABLE` after the last one.
///
/// # Safety
///
/// `drop` must be null or a live handle; `out_key` must point to 32 writable
/// bytes, `name` to `capacity`, and `out_kind` and `out_platform` to one each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_ready_at(
    drop: *const OynaDrop,
    index: u32,
    out_key: *mut u8,
    name: *mut c_char,
    capacity: usize,
    out_kind: *mut u8,
    out_platform: *mut u8,
) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    if out_key.is_null()
        || name.is_null()
        || capacity == 0
        || out_kind.is_null()
        || out_platform.is_null()
    {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "somewhere to write is missing");
    }
    let Some(ready) = lock(&drop.shared.ready).get(index as usize).cloned() else {
        return fail_message(OYNA_ERROR_NOT_AVAILABLE, "no more devices");
    };
    // SAFETY: every pointer was checked and is as large as the contract says.
    unsafe {
        out_key.cast::<od::Key>().write_unaligned(ready.key);
        *out_kind = kind_byte(Some(ready.kind));
        *out_platform = ready.platform.as_u8();
    }
    write_utf8_cstr(&ready.name, name, capacity);
    OYNA_OK
}

/// The person's answer to an offer or a screen that asked. Too late does
/// nothing.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_answer(drop: *const OynaDrop, id: u64, accept: i32) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        Ok(drop) => {
            drop.shared.service.answer(id, accept != 0);
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// Stops receiving one Drop and deletes its unfinished file.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_cancel(drop: *const OynaDrop, id: u64) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        Ok(drop) => {
            drop.shared.service.cancel(id);
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// Connects to a ready device when the person picks it, before the flick, so
/// both screens can move together. Its id comes back in `out_id`; the last event
/// for it is `OYNA_DROP_SENT` or `OYNA_DROP_FAILED`.
///
/// Returns `OYNA_ERROR_NOT_CONNECTED` when that device is not ready.
///
/// # Safety
///
/// `drop` must be null or a live handle; `key` must point to 32 readable bytes
/// and `out_id` to a writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_start(
    drop: *const OynaDrop,
    key: *const u8,
    out_id: *mut u64,
) -> i32 {
    // SAFETY: per this function's contract.
    let (drop, key) = match unsafe { (handle(drop), read_key(key)) } {
        (Ok(drop), Ok(key)) => (drop, key),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    if out_id.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "out_id is required");
    }
    match drop.send(key) {
        Ok(id) => {
            // SAFETY: checked non-null and writable per the contract.
            unsafe { *out_id = id };
            OYNA_OK
        }
        Err(message) => fail_message(OYNA_ERROR_NOT_CONNECTED, &message),
    }
}

/// The gesture started (`count` above 0) or was given up (0). `content` is 0 for
/// files, 1 for photos and 2 for videos; `grid` is null or 16x16 RGB.
///
/// # Safety
///
/// `drop` must be null or a live handle; `grid` must be null or point to 768
/// readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_near(
    drop: *const OynaDrop,
    id: u64,
    content: i32,
    count: u16,
    grid: *const u8,
) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    let near = if count == 0 {
        od::DropNear::Gone
    } else {
        od::DropNear::Here {
            kind: match content {
                1 => od::DropKind::Photos,
                2 => od::DropKind::Videos,
                _ => od::DropKind::Files,
            },
            count,
            grid: (!grid.is_null())
                // SAFETY: 768 readable bytes, per the contract.
                .then(|| unsafe { std::slice::from_raw_parts(grid, GRID_BYTES) }.to_vec()),
        }
    };
    drop.shared.command(id, od::SendCommand::Near(near))
}

/// Where the photo is. Call it for every frame; a late one is skipped.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_moved(
    drop: *const OynaDrop,
    id: u64,
    through: f32,
    offset: f32,
    speed: f32,
) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    let room = lock(&drop.shared.senders)
        .get(&id)
        .is_some_and(|sender| sender.capacity() > KEPT_FREE);
    if room {
        let motion = to_motion(through, offset, speed);
        return drop.shared.command(id, od::SendCommand::Motion(motion));
    }
    OYNA_OK
}

/// A JPEG of at most 64 KiB, about 640 pixels wide.
///
/// # Safety
///
/// `drop` must be null or a live handle; `jpeg` must point to `len` readable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_preview(
    drop: *const OynaDrop,
    id: u64,
    jpeg: *const u8,
    len: usize,
) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    if jpeg.is_null() || len == 0 || len > MAX_PREVIEW {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "a preview has 1 to 65536 bytes",
        );
    }
    // SAFETY: `len` readable bytes, per the contract.
    let jpeg = unsafe { std::slice::from_raw_parts(jpeg, len) }.to_vec();
    drop.shared.command(id, od::SendCommand::Preview(jpeg))
}

/// The flick: offers these files. When one cannot be opened nothing is offered
/// and `OYNA_ERROR_NOT_AVAILABLE` comes back; the Drop is still in the hand.
///
/// # Safety
///
/// `drop` must be null or a live handle; `paths` must point to `count` pointers
/// to NUL-terminated UTF-8 paths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_files(
    drop: *const OynaDrop,
    id: u64,
    paths: *const *const c_char,
    count: u32,
) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    if paths.is_null() || count == 0 || count > MAX_FILES {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "1 to 256 paths are required");
    }
    let mut sources = Vec::new();
    for index in 0..count as usize {
        // SAFETY: `count` readable pointers to strings, per the contract.
        let path = match unsafe { read_string(*paths.add(index), MAX_PATH_BYTES, "a path") } {
            Ok(path) => PathBuf::from(path),
            Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
        };
        match source(&path) {
            Ok(source) => sources.push(source),
            Err(error) => {
                return fail_message(OYNA_ERROR_NOT_AVAILABLE, &format!("a file: {error}"));
            }
        }
    }
    drop.shared.command(id, od::SendCommand::Files(sources))
}

fn source(path: &Path) -> std::io::Result<od::DropSource> {
    let bytes = File::open(path)?;
    let about = bytes.metadata()?;
    let name = path.file_name().and_then(|name| name.to_str());
    let (true, Some(name)) = (about.is_file(), name) else {
        return Err(std::io::Error::other("not a file"));
    };
    Ok(od::DropSource {
        name: name.to_owned(),
        size: about.len(),
        bytes: Box::new(bytes),
    })
}

/// Asks to open this PC's own screen there, which it already serves on `port`.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_show(drop: *const OynaDrop, id: u64, port: u16) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        Ok(drop) => drop.shared.command(id, od::SendCommand::Show(port)),
        Err(code) => code,
    }
}

/// Stops a Drop from this PC at any point.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_send_cancel(drop: *const OynaDrop, id: u64) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        // Letting go of the commands cancels it too, and always fits.
        Ok(drop) => {
            lock(&drop.shared.senders).remove(&id);
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// Forgets what Bluetooth heard. Call it when the sending screen opens.
///
/// # Safety
///
/// `drop` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_seek(drop: *const OynaDrop) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(drop) } {
        Ok(drop) => {
            *lock(&drop.shared.nearness) =
                od::NearestDevice::new(Arc::clone(drop.shared.device.trust()));
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// One service UUID from the air, 16 bytes in network order, and its strength.
///
/// # Safety
///
/// `drop` must be null or a live handle; `uuid` must point to 16 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_heard(drop: *const OynaDrop, uuid: *const u8, dbm: i16) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    if uuid.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "uuid is required");
    }
    // SAFETY: 16 readable bytes, per the contract.
    let uuid = unsafe { std::slice::from_raw_parts(uuid, oyna_core::BEACON_LEN) };
    lock(&drop.shared.nearness).heard(uuid, dbm);
    OYNA_OK
}

/// The nearest of My Devices that is ready, once it is clear; otherwise
/// `OYNA_ERROR_NOT_AVAILABLE`. It only suggests; the person sends.
///
/// # Safety
///
/// `drop` must be null or a live handle; `out_key` must point to 32 writable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_nearest(drop: *const OynaDrop, out_key: *mut u8) -> i32 {
    // SAFETY: per this function's contract.
    let drop = match unsafe { handle(drop) } {
        Ok(drop) => drop,
        Err(code) => return code,
    };
    if out_key.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "out_key is required");
    }
    let mine: Vec<od::Key> = lock(&drop.shared.ready)
        .iter()
        .filter(|ready| ready.kind == DeviceKind::Personal)
        .map(|ready| ready.key)
        .collect();
    let Some(key) = lock(&drop.shared.nearness).nearest(&mine) else {
        return OYNA_ERROR_NOT_AVAILABLE;
    };
    // SAFETY: checked non-null, 32 writable bytes per the contract.
    unsafe { out_key.cast::<od::Key>().write_unaligned(key) };
    OYNA_OK
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::undocumented_unsafe_blocks
)]
mod tests {
    use std::ffi::CStr;

    use oyna_core::testing::MemoryKeyStore;

    use super::*;

    /// What a shell would copy out of an event.
    #[derive(Debug, Default)]
    struct Heard {
        id: u64,
        kind: i32,
        value: i32,
        peer: String,
        text: String,
        data: usize,
        count: u16,
        port: u16,
        ask: bool,
    }

    unsafe extern "C" fn hear(user_data: *mut c_void, event: *const OynaDropEvent) {
        let (sender, event) = unsafe { (&*user_data.cast::<Sender<Heard>>(), &*event) };
        let read = |text: *const c_char| {
            if text.is_null() {
                return String::new();
            }
            unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned()
        };
        let heard = Heard {
            id: event.id,
            kind: event.kind,
            value: event.value,
            peer: read(event.peer_name),
            text: read(event.text),
            data: event.data_len,
            count: event.count,
            port: event.port,
            ask: event.ask != 0,
        };
        if sender.send(heard).is_err() {
            tracing::debug!("the test is over");
        }
    }

    /// A PC with Drop running, as the shell starts it.
    struct Pc {
        drop: *mut OynaDrop,
        events: Receiver<Heard>,
        runtime: Arc<DeviceRuntime>,
        dir: tempfile::TempDir,
        _ears: Box<Sender<Heard>>,
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            unsafe { oyna_drop_free(self.drop) };
        }
    }

    impl Pc {
        fn runtime(name: &str) -> (Arc<DeviceRuntime>, tempfile::TempDir) {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(MemoryKeyStore::new());
            let runtime = DeviceRuntime::open(dir.path(), store, name, Platform::Windows).unwrap();
            (Arc::new(runtime), dir)
        }

        fn start((runtime, dir): (Arc<DeviceRuntime>, tempfile::TempDir), look: bool) -> Self {
            let (sender, events) = channel();
            let ears = Box::new(sender);
            let heard = Ears {
                callback: hear,
                user_data: ptr::from_ref(&*ears).expose_provenance(),
            };
            let folder = dir.path().join("received");
            let started = OynaDrop::start(Arc::clone(&runtime), folder, heard, look).unwrap();
            let drop = Box::into_raw(Box::new(started));
            Self {
                drop,
                events,
                runtime,
                dir,
                _ears: ears,
            }
        }

        fn key(&self) -> od::Key {
            self.runtime.identity().public_key().try_into().unwrap()
        }

        fn wait(&self, kind: i32) -> Heard {
            let until = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                let left = until.saturating_duration_since(std::time::Instant::now());
                let heard = self.events.recv_timeout(left).expect("nothing was heard");
                if heard.kind == kind {
                    return heard;
                }
                assert!(heard.kind != OYNA_DROP_FAILED, "{heard:?}");
            }
        }

        /// Whether the network would show it; puts the other there by hand, so
        /// no test depends on multicast.
        fn sees(&self, other: &Self, kind: DeviceKind) {
            let port = loop {
                let port = other.shared().port.load(Ordering::Acquire);
                if port != 0 {
                    break port;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            *lock(&self.shared().ready) = vec![Ready {
                key: other.key(),
                name: "Other".to_owned(),
                platform: Platform::Windows,
                kind,
                host: "127.0.0.1".to_owned(),
                port,
            }];
        }

        fn shared(&self) -> &Shared {
            unsafe { &(*self.drop).shared }
        }

        fn begin(&self, key: &od::Key) -> u64 {
            let mut id = 0;
            let code = unsafe { oyna_drop_send_start(self.drop, key.as_ptr(), &raw mut id) };
            assert_eq!(code, OYNA_OK);
            id
        }
    }

    fn two_of_mine(look: bool) -> (Pc, Pc) {
        let (one, two) = (Pc::runtime("One"), Pc::runtime("Two"));
        let key = |pc: &(Arc<DeviceRuntime>, _)| pc.0.identity().public_key().try_into().unwrap();
        one.0
            .add_local_sibling(key(&two), "Two", Platform::Windows)
            .unwrap();
        two.0
            .add_local_sibling(key(&one), "One", Platform::Windows)
            .unwrap();
        let (one, two) = (Pc::start(one, look), Pc::start(two, look));
        assert_eq!(
            unsafe { oyna_drop_set_receiving(two.drop, OYNA_DROP_KNOWN) },
            OYNA_OK
        );
        if !look {
            one.sees(&two, DeviceKind::Personal);
        }
        (one, two)
    }

    #[test]
    fn adapter_delivers_files_without_overwriting_or_opening_a_session() {
        let (one, two) = two_of_mine(false);
        let folder = two.dir.path().join("received");
        std::fs::create_dir_all(&folder).unwrap();
        let original = folder.join("image.jpg");
        std::fs::write(&original, b"keep me").unwrap();
        let source = one.dir.path().join("image.jpg");
        std::fs::write(&source, b"picture bytes").unwrap();
        let path = c_string(source.to_str().unwrap());
        let id = one.begin(&two.key());
        one.wait(OYNA_DROP_CONNECTED);
        assert_eq!(
            unsafe { oyna_drop_send_files(one.drop, id, [path.as_ptr()].as_ptr(), 1) },
            OYNA_OK
        );
        let saved = two.wait(OYNA_DROP_SAVED);
        assert_eq!(std::fs::read(original).unwrap(), b"keep me");
        assert_eq!(
            std::fs::read(folder.join(saved.text)).unwrap(),
            b"picture bytes"
        );
        one.wait(OYNA_DROP_SENT);
    }

    #[test]
    fn several_files_go_from_one_pc_to_another() {
        let (one, two) = two_of_mine(false);
        let bytes = vec![0x5a; 300_000];
        let paths: Vec<CString> = ["Photo.jpg", "Notes – 1.pdf"]
            .iter()
            .map(|name| {
                let path = one.dir.path().join(name);
                std::fs::write(&path, &bytes).unwrap();
                c_string(path.to_str().unwrap())
            })
            .collect();
        let pointers: Vec<*const c_char> = paths.iter().map(|path| path.as_ptr()).collect();

        let id = one.begin(&two.key());
        assert_eq!(one.wait(OYNA_DROP_CONNECTED).peer, "Two");
        let grid = [9u8; GRID_BYTES];
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 0];
        unsafe {
            assert_eq!(
                oyna_drop_send_near(one.drop, id, 1, 2, grid.as_ptr()),
                OYNA_OK
            );
            assert_eq!(
                oyna_drop_send_preview(one.drop, id, jpeg.as_ptr(), jpeg.len()),
                OYNA_OK
            );
            assert_eq!(oyna_drop_send_moved(one.drop, id, 0.5, 0.0, 1.0), OYNA_OK);
        }
        let near = two.wait(OYNA_DROP_NEAR);
        assert_eq!(
            (near.peer.as_str(), near.value, near.count, near.data),
            ("One", 1, 2, GRID_BYTES)
        );

        // A file that is gone, or a folder, leaves the Drop in the hand.
        let folder = c_string(one.dir.path().to_str().unwrap());
        assert_eq!(
            unsafe { oyna_drop_send_files(one.drop, id, [folder.as_ptr()].as_ptr(), 1) },
            OYNA_ERROR_NOT_AVAILABLE
        );
        assert_eq!(
            unsafe { oyna_drop_send_files(one.drop, id, pointers.as_ptr(), 2) },
            OYNA_OK
        );
        let offer = two.wait(OYNA_DROP_OFFER);
        assert!(!offer.ask);
        assert_eq!(offer.text, "Photo.jpg\nNotes – 1.pdf");
        let saved = two.wait(OYNA_DROP_SAVED);
        assert_eq!((saved.id, saved.count), (offer.id, 2));
        for name in saved.text.lines() {
            let there = std::fs::read(two.dir.path().join("received").join(name)).unwrap();
            assert!(there == bytes, "{name} changed on the way");
        }
        let sent = one.wait(OYNA_DROP_SENT);
        assert_eq!((sent.id, sent.count), (id, 2));
        // Over: nothing more can be said about it.
        assert_eq!(
            unsafe { oyna_drop_send_show(one.drop, id, 5901) },
            OYNA_ERROR_NOT_CONNECTED
        );
    }

    #[test]
    fn a_screen_opens_there_only_after_a_yes() {
        let (one, two) = two_of_mine(false);
        for yes in [false, true] {
            let id = one.begin(&two.key());
            assert_eq!(unsafe { oyna_drop_send_show(one.drop, id, 5907) }, OYNA_OK);
            let show = two.wait(OYNA_DROP_SHOW);
            assert_eq!(show.peer, "One");
            assert_eq!(
                unsafe { oyna_drop_answer(two.drop, show.id, i32::from(yes)) },
                OYNA_OK
            );
            if yes {
                let open = two.wait(OYNA_DROP_OPEN);
                assert_eq!((open.text.as_str(), open.port), ("127.0.0.1", 5907));
                assert_eq!(one.wait(OYNA_DROP_SENT).count, 0);
            } else {
                assert_eq!(two.wait(OYNA_DROP_ENDED).value, OYNA_DROP_END_DECLINED);
                let no = one.events.recv_timeout(Duration::from_secs(10)).unwrap();
                let no = if no.kind == OYNA_DROP_CONNECTED {
                    one.events.recv_timeout(Duration::from_secs(10)).unwrap()
                } else {
                    no
                };
                assert_eq!(
                    (no.kind, no.value),
                    (OYNA_DROP_FAILED, OYNA_DROP_FAIL_DECLINED)
                );
            }
        }
    }

    #[test]
    fn nothing_arrives_while_receiving_is_off_and_a_cancel_ends_it() {
        let (one, two) = two_of_mine(false);
        unsafe { oyna_drop_set_receiving(two.drop, OYNA_DROP_OFF) };
        one.begin(&two.key());
        let failed = one.events.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(
            (failed.kind, failed.value),
            (OYNA_DROP_FAILED, OYNA_DROP_FAIL_UNREACHABLE)
        );
        unsafe { oyna_drop_set_receiving(two.drop, OYNA_DROP_KNOWN) };
        let id = one.begin(&two.key());
        one.wait(OYNA_DROP_CONNECTED);
        unsafe {
            oyna_drop_send_near(one.drop, id, 0, 1, ptr::null());
            two.wait(OYNA_DROP_NEAR);
            oyna_drop_send_cancel(one.drop, id);
        }
        let ended = one.events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            (ended.kind, ended.value),
            (OYNA_DROP_FAILED, OYNA_DROP_FAIL_CANCELLED)
        );
        assert_eq!(
            two.wait(OYNA_DROP_ENDED).value,
            OYNA_DROP_END_SENDER_CANCELLED
        );
    }

    #[test]
    fn clipboard_query_errors_are_negative() {
        // SAFETY: both pointers are null, which must be rejected.
        let result = unsafe { oyna_drop_universal_clipboard(ptr::null(), ptr::null()) };
        assert_eq!(result, -OYNA_ERROR_INVALID_ARGUMENT);
    }

    #[test]
    fn what_the_shell_gets_wrong_is_refused() {
        let pc = Pc::start(Pc::runtime("PC"), false);
        let stranger = [7u8; 32];
        let mut id = 0;
        let identity = OynaIdentity {
            runtime: Arc::clone(&pc.runtime),
        };
        for (folder, callback) in [("", Some(hear as _)), ("folder", None)] {
            let (folder, mut error) = (c_string(folder), 0);
            let none = unsafe {
                oyna_drop_start(
                    &raw const identity,
                    folder.as_ptr(),
                    callback,
                    ptr::null_mut(),
                    &raw mut error,
                )
            };
            assert!(none.is_null());
            assert_eq!(error, OYNA_ERROR_INVALID_ARGUMENT);
        }
        unsafe {
            assert_eq!(
                oyna_drop_set_receiving(ptr::null(), 0),
                OYNA_ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                oyna_drop_set_receiving(pc.drop, 3),
                OYNA_ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                oyna_drop_send_start(pc.drop, stranger.as_ptr(), &raw mut id),
                OYNA_ERROR_NOT_CONNECTED
            );
            assert_eq!(
                oyna_drop_send_preview(pc.drop, 1, stranger.as_ptr(), MAX_PREVIEW + 1),
                OYNA_ERROR_INVALID_ARGUMENT
            );
            assert_eq!(oyna_drop_send_moved(pc.drop, 1, 0.0, 0.0, 0.0), OYNA_OK);
            let mut key = [0u8; 32];
            assert_eq!(
                oyna_drop_nearest(pc.drop, key.as_mut_ptr()),
                OYNA_ERROR_NOT_AVAILABLE
            );
            assert_eq!(oyna_drop_heard(pc.drop, stranger.as_ptr(), -40), OYNA_OK);
            oyna_drop_free(ptr::null_mut());
        }
    }

    #[test]
    fn movement_outside_its_range_is_held_at_the_edge() {
        let motion = to_motion(7.0, f32::NAN, f32::INFINITY);
        assert_eq!(
            (motion.through, motion.offset, motion.speed),
            (u16::MAX, 0, i32::MAX)
        );
    }

    /// The whole way with real multicast: `cargo test -p oyna-win-ffi -- --ignored`.
    #[test]
    #[ignore = "uses the real network"]
    fn two_pcs_find_each_other_by_themselves() {
        let (one, two) = two_of_mine(true);
        // Paired before Drop, so they first have to meet.
        one.wait(OYNA_DROP_READY);
        let (mut key, mut name, mut kind, mut platform) = ([0u8; 32], [0; 64], 9, 0);
        let mut read = |index| unsafe {
            oyna_drop_ready_at(
                one.drop,
                index,
                key.as_mut_ptr(),
                name.as_mut_ptr(),
                name.len(),
                &raw mut kind,
                &raw mut platform,
            )
        };
        assert_eq!(read(0), OYNA_OK);
        assert_eq!(read(1), OYNA_ERROR_NOT_AVAILABLE);
        assert_eq!((key, kind), (two.key(), 0));
        let name = unsafe { CStr::from_ptr(name.as_ptr()) };
        assert_eq!(name.to_str(), Ok("Two"));
    }
}
