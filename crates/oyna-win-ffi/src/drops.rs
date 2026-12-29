//! One WinUI process, one Drop listener. No managed callbacks survive window teardown.
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};
use oyna_bonjour_discovery::drop::{DropAdvertiser, scan_drop_targets};
use oyna_drop::{self as od, DropDevice, DropService, ReceiveEvent, SendCommand, SendEvent};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::{CString, c_char},
    fs::File,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{net::TcpListener, sync::mpsc, task::JoinSet};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Command {
    Configure { folder: PathBuf, receive: bool },
    Power { value: u16 },
    Scan,
    Request { key: String, code: u8 },
    Send { key: String, paths: Vec<PathBuf> },
    Answer { id: u64, yes: bool },
    Cancel { id: u64 },
}
type Events = mpsc::Sender<Value>;
struct Bridge {
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Value>,
}
static SHARE_TARGETS: std::sync::LazyLock<Mutex<Targets>> =
    std::sync::LazyLock::new(Mutex::default);

/// # Safety
/// Both strings are valid NUL-terminated UTF-8. The caller exclusively owns
/// the supplied buffer of length bytes for this call. Zero lengths allow null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_shared(
    peer: *const c_char,
    mode: u8,
    item: *const c_char,
    buffer: *mut u8,
    length: i32,
) -> i32 {
    // SAFETY: strings live through this call per the ABI.
    let Ok(hex) = (unsafe { crate::strings::read_string(peer, 64, "peer") }) else {
        return -1;
    };
    // SAFETY: same lifetime as the peer.
    let Ok(name) = (unsafe { crate::strings::read_string(item, 255, "item") }) else {
        return -1;
    };
    if !(0..=8 * 1024 * 1024).contains(&length) || (length != 0 && buffer.is_null()) {
        return -1;
    }
    let Some(service) = LIVE.lock().ok().and_then(|s| s.upgrade()) else {
        return -1;
    };
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return -1;
    }
    let mut key = [0u8; 32];
    for (index, v) in key.iter_mut().enumerate() {
        let Ok(n) = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16) else {
            return -1;
        };
        *v = n;
    }
    let Ok(size) = usize::try_from(length) else {
        return -1;
    };
    if mode != 255 {
        let data = if size == 0 {
            Vec::new()
        } else {
            // SAFETY: the caller supplies size readable bytes.
            unsafe { std::slice::from_raw_parts(buffer, size) }.to_vec()
        };
        return service
            .publish_shared(key, mode, &name, data)
            .map_or(-1, i32::from);
    }
    let Some((_, addr)) = SHARE_TARGETS
        .lock()
        .ok()
        .and_then(|m| m.get(&hex.to_ascii_uppercase()).copied())
    else {
        return -1;
    };
    let (Some(runtime), Ok(executor)) =
        (crate::identity::latest_runtime(), crate::session::runtime())
    else {
        return -1;
    };
    let client = DropDevice {
        identity: runtime.identity().clone(),
        trust: runtime.trust().clone(),
        name: runtime.name(),
    };
    let Ok(bytes) = executor.block_on(od::read_shared(&client, addr, key, &name)) else {
        return -1;
    };
    if bytes.len() > size {
        return -1;
    }
    if !bytes.is_empty() {
        // SAFETY: bounded above by the writable buffer, independent Rust allocation.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
        }
    }
    i32::try_from(bytes.len()).unwrap_or(-1)
}

static LIVE: Mutex<std::sync::Weak<DropService>> = Mutex::new(std::sync::Weak::new());

/// Set a fixed local output preset after an explicit approval.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_output_preset(code: u8) -> u8 {
    #[cfg(windows)]
    {
        use oyna_windows_host::audio_output::{WasapiAudioHal, WindowsAudioHal};
        let Ok(Some(id)) = WasapiAudioHal.default_render_endpoint() else {
            return 0;
        };
        let result = match code {
            2 | 3 => WasapiAudioHal.set_mute(&id, code == 2),
            4..=6 => WasapiAudioHal.set_volume(&id, f32::from(code - 3) / 4.0),
            _ => return 0,
        };
        u8::from(result.is_ok())
    }
    #[cfg(not(windows))]
    {
        let _ = code;
        0
    }
}

/// Only a fresh prompt in the current receiver can consume this grant.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_drop_claim(id: u64) -> u8 {
    u8::from(
        LIVE.lock()
            .ok()
            .and_then(|weak| weak.upgrade())
            .is_some_and(|s| s.claim_action(id)),
    )
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

/// Start against the same live identity as discovery.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_drop_start() -> i32 {
    let (Some(runtime), Ok(executor), Ok(mut guard)) = (
        crate::identity::latest_runtime(),
        crate::session::runtime(),
        BRIDGE.lock(),
    ) else {
        return OYNA_ERROR_NOT_AVAILABLE;
    };
    if guard.is_some() {
        return OYNA_OK;
    }
    let device = DropDevice {
        identity: runtime.identity().clone(),
        trust: runtime.trust().clone(),
        name: runtime.name(),
    };
    let (commands, rx) = mpsc::channel(32);
    let (tx, events) = mpsc::channel(128);
    executor.spawn(run(device, rx, tx));
    *guard = Some(Bridge { commands, events });
    OYNA_OK
}
/// Closing the command channel drops the listener and all child transfers.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_drop_stop() {
    if let Ok(mut guard) = BRIDGE.lock() {
        *guard = None;
    }
}

/// # Safety
/// The pointer must be null or a terminated UTF-8 string valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_command(json: *const c_char) -> i32 {
    // SAFETY: the caller supplies the string for this call.
    let Ok(input) = (unsafe { crate::strings::read_string(json, 1024 * 1024, "drop") }) else {
        return OYNA_ERROR_INVALID_ARGUMENT;
    };
    let Ok(command) = serde_json::from_str(&input) else {
        return OYNA_ERROR_INVALID_ARGUMENT;
    };
    if BRIDGE
        .lock()
        .ok()
        .and_then(|bridge| bridge.as_ref()?.commands.try_send(command).ok())
        .is_some()
    {
        OYNA_OK
    } else {
        OYNA_ERROR_NOT_AVAILABLE
    }
}
/// A caller-owned event or null when caught up.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_drop_next() -> *mut c_char {
    BRIDGE
        .lock()
        .ok()
        .and_then(|mut bridge| bridge.as_mut()?.events.try_recv().ok())
        .map_or(std::ptr::null_mut(), |event| {
            crate::strings::c_string(&event.to_string()).into_raw()
        })
}
/// # Safety
/// Pass only an unreleased result of oyna_drop_next, exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_release(json: *mut c_char) {
    if !json.is_null() {
        // SAFETY: ownership returns to Rust per caller contract.
        drop(unsafe { CString::from_raw(json) });
    }
}

struct Inbox {
    folder: PathBuf,
    events: Events,
}
impl od::DropApp for Inbox {
    fn open_sink(&self) -> Result<Box<dyn od::FileSink>, String> {
        #[cfg(windows)]
        let sink = oyna_windows_host::files::WindowsFileSink::open_in(&self.folder);
        #[cfg(unix)]
        let sink = oyna_protocol::files::fs_unix::UnixFileSink::open_in_with(&self.folder, false);
        sink.map(|s| Box::new(s) as Box<dyn od::FileSink>)
            .map_err(|e| e.to_string())
    }
    fn on_event(&self, id: u64, event: ReceiveEvent) {
        let message = match event {
            ReceiveEvent::Action { peer, code } => {
                json!({"kind":"action","id":id,"name":peer.name,"code":code})
            }
            ReceiveEvent::Offer {
                peer,
                items,
                total_bytes,
                ask,
            } => {
                json!({"kind":"offer","id":id,"name":peer.name,"files":items.iter().take(6).map(|i|&i.name).collect::<Vec<_>>(),"count":items.len(),"total":total_bytes,"ask":ask,"risk":items.iter().any(|i|i.risk.is_some())})
            }
            ReceiveEvent::Progress { received, total } => {
                json!({"kind":"progress","id":id,"bytes":received,"total":total})
            }
            ReceiveEvent::Saved(names) => {
                json!({"kind":"saved","id":id,"count":names.len(),"folder":self.folder})
            }
            ReceiveEvent::Ended(_) => json!({"kind":"ended","id":id}),
            ReceiveEvent::Show(_) => json!({"kind":"decline","id":id}),
            _ => return,
        };
        emit(&self.events, message);
    }
}
fn emit(events: &Events, message: Value) {
    // Reserve space for decisions and completion when WinUI is busy.
    if message["kind"] == "progress" && events.capacity() < 24 {
        return;
    }
    if events.try_send(message).is_err() {
        tracing::debug!("Drop UI queue unavailable");
    }
}
type Targets = HashMap<String, (od::Key, SocketAddr)>;
async fn discover(device: DropDevice) -> Targets {
    let devices = device.trust.lock().map(|t| t.devices()).unwrap_or_default();
    if devices.is_empty() {
        return Targets::new();
    }
    let missing = devices.iter().any(|d| d.adv_key.is_none());
    let found = tokio::task::spawn_blocking(move || {
        scan_drop_targets(Duration::from_millis(1400), &devices)
    })
    .await
    .unwrap_or_default();
    let mut targets = Targets::new();
    let mut attempts = 0;
    for target in found {
        let addr = SocketAddr::new(target.ip, target.port);
        let key = if let Some(key) = target.device {
            key
        } else if missing && attempts < 3 {
            attempts += 1;
            let Ok(Ok(peer)) =
                tokio::time::timeout(Duration::from_secs(3), od::meet(&device, addr)).await
            else {
                continue;
            };
            peer.key
        } else {
            continue;
        };
        let hex = key.iter().fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write;
            let _ = write!(s, "{b:02X}");
            s
        });
        targets.insert(hex, (key, addr));
    }
    targets
}
async fn transmit(
    device: DropDevice,
    target: (od::Key, SocketAddr),
    paths: Vec<PathBuf>,
    tx: mpsc::Sender<SendCommand>,
    rx: mpsc::Receiver<SendCommand>,
    events: Events,
) -> Option<()> {
    let files = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let file = File::open(&path).ok()?;
                let info = file.metadata().ok()?;
                if !info.is_file() {
                    return None;
                }
                Some(od::DropSource {
                    name: path.file_name()?.to_str()?.to_owned(),
                    size: info.len(),
                    bytes: Box::new(file),
                })
            })
            .collect::<Option<Vec<_>>>()
    })
    .await
    .ok()??;
    tx.send(SendCommand::Files(files)).await.ok()?;
    od::send(
        &device,
        target.1,
        od::DropTarget::Trusted(target.0),
        rx,
        |event| {
            if let SendEvent::Progress { sent, total } = event {
                emit(
                    &events,
                    json!({"kind":"progress","id":0,"bytes":sent,"total":total}),
                );
            }
        },
    )
    .await
    .ok()
    .map(|_| ())
}

async fn advertise(device: &DropDevice, port: u16) -> Option<(u64, DropAdvertiser)> {
    let key = device.identity.advertising_key();
    let day = key.day(SystemTime::now());
    let advert = oyna_core::DropAdvert {
        rid: key.rid_on(day),
        open_name: None,
    };
    tokio::task::spawn_blocking(move || {
        DropAdvertiser::register(port, &advert, "Windows")
            .ok()
            .map(|ad| (day, ad))
    })
    .await
    .ok()
    .flatten()
}

async fn run(device: DropDevice, mut commands: mpsc::Receiver<Command>, events: Events) {
    let mut targets = Targets::new();
    let mut scans = JoinSet::new();
    let mut reads = JoinSet::new();
    let mut sends = JoinSet::new();
    let mut requests = JoinSet::new();
    let mut listeners = JoinSet::new();
    let mut outgoing: Option<mpsc::Sender<SendCommand>> = None;
    let mut receiver: Option<(Arc<DropService>, u16)> = None;
    let mut ad: Option<(u64, DropAdvertiser)> = None;
    let mut power = 255;
    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            Some(result) = scans.join_next() => {
                targets = result.unwrap_or_default();
                if let Ok(mut known)=SHARE_TARGETS.lock(){known.clone_from(&targets);}
                emit(&events, json!({"kind":"targets", "keys":targets.keys().collect::<Vec<_>>()}));
                for (hex, &(key, addr)) in &targets {
                    let device = device.clone();
                    let hex = hex.clone();
                    reads.spawn(async move { (hex, od::battery(&device, addr, key).await.ok()) });
                }
                continue;
            }
            Some(Ok((key, value))) = reads.join_next() => {
                emit(&events, json!({"kind":"power", "key":key, "value":value}));
                continue;
            }
            Some(result) = requests.join_next() => {
                emit(&events,json!({"kind":"answer","yes":matches!(result,Ok(true))}));
                continue;
            }
            Some(result) = sends.join_next() => {
                outgoing = None;
                let kind = if matches!(result, Ok(Some(()))) { "sent" } else { "failed" };
                emit(&events, json!({"kind":kind, "id":0}));
                continue;
            }
            Some(_) = listeners.join_next() => {
                receiver = None;
                ad = None;
                emit(&events, json!({"kind":"unavailable"}));
                continue;
            }
        };
        match command {
            None => break,
            Some(Command::Configure { folder, receive }) => {
                if let Some((service, _)) = receiver.take() {
                    service.set_receiving(od::Receiving::Off);
                }
                listeners.shutdown().await;
                ad = None;
                if !receive {
                    continue;
                }
                let Ok(socket) = TcpListener::bind(
                    &[
                        SocketAddr::from(([0, 0, 0, 0], 5905)),
                        SocketAddr::from(([0, 0, 0, 0], 0)),
                    ][..],
                )
                .await
                else {
                    emit(&events, json!({"kind":"unavailable"}));
                    continue;
                };
                let Ok(addr) = socket.local_addr() else {
                    continue;
                };
                let service = DropService::new(
                    device.clone(),
                    Arc::new(Inbox {
                        folder,
                        events: events.clone(),
                    }),
                );
                if let Ok(mut live) = LIVE.lock() {
                    *live = Arc::downgrade(&service);
                }
                service.set_battery(power);
                service.set_receiving(od::Receiving::Known);
                listeners.spawn(service.clone().listen(socket));
                receiver = Some((service, addr.port()));
                ad = advertise(&device, addr.port()).await;
                if ad.is_none() {
                    emit(&events, json!({"kind":"unavailable"}));
                }
            }
            Some(Command::Power { value }) => {
                power = value;
                if let Some((service, port)) = &receiver {
                    service.set_battery(value);
                    let day = device.identity.advertising_key().day(SystemTime::now());
                    if ad.as_ref().is_none_or(|a| a.0 != day) {
                        drop(ad.take());
                        ad = advertise(&device, *port).await;
                    }
                }
            }
            Some(Command::Scan) => {
                if scans.is_empty() && reads.is_empty() {
                    scans.spawn(discover(device.clone()));
                }
            }
            Some(Command::Request { key, code }) => {
                if let Some(&(key, addr)) = targets
                    .get(&key.to_ascii_uppercase())
                    .filter(|_| requests.is_empty())
                {
                    let client = device.clone();
                    requests.spawn(async move {
                        od::request_action(&client, addr, key, code)
                            .await
                            .unwrap_or(false)
                    });
                } else {
                    emit(&events, json!({"kind":"answer","yes":false}));
                }
            }
            Some(Command::Send { key, paths }) => {
                let Some(&target) = targets.get(&key.to_ascii_uppercase()).filter(|_| {
                    outgoing.is_none()
                        && !paths.is_empty()
                        && paths.len() <= usize::from(oyna_protocol::files::DEFAULT_MAX_FILES)
                }) else {
                    emit(&events, json!({"kind":"failed","id":0}));
                    continue;
                };
                let (tx, rx) = mpsc::channel(4);
                outgoing = Some(tx.clone());
                sends.spawn(transmit(
                    device.clone(),
                    target,
                    paths,
                    tx,
                    rx,
                    events.clone(),
                ));
            }
            Some(Command::Answer { id, yes }) => {
                if let Some((service, _)) = &receiver {
                    service.answer(id, yes);
                }
            }
            Some(Command::Cancel { id: 0 }) => {
                if let Some(tx) = &outgoing {
                    let _ = tx.try_send(SendCommand::Cancel);
                }
            }
            Some(Command::Cancel { id }) => {
                if let Some((service, _)) = &receiver {
                    service.cancel(id);
                }
            }
        }
    }
    drop(ad);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use oyna_core::{
        DeviceId, DeviceKind, Identity, PairedPeer, Platform, TrustStore, testing::MemoryKeyStore,
    };
    fn make_device(path: &std::path::Path, name: &str) -> DropDevice {
        let keys = Arc::new(MemoryKeyStore::new());
        let identity = Identity::load_or_create(&*keys, path).unwrap();
        let trust = TrustStore::load_or_create(&identity, keys, path).unwrap();
        DropDevice {
            identity: Arc::new(identity),
            trust: Arc::new(Mutex::new(trust)),
            name: name.to_owned(),
        }
    }
    fn pair(a: &DropDevice, b: &DropDevice) -> od::Key {
        let key = b.identity.public_key().try_into().unwrap();
        let peer = PairedPeer {
            public_key: key,
            device_id: DeviceId::from_public_key(&key),
            name: b.name.clone(),
            platform: Platform::Windows,
        };
        a.trust
            .lock()
            .unwrap()
            .add_paired_without_prompt(&peer, Platform::Windows, DeviceKind::Personal, 1)
            .unwrap();
        key
    }
    #[tokio::test]
    async fn adapter_delivers_files_without_overwriting_or_opening_a_session() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let inbox = tempfile::tempdir().unwrap();
        let a = make_device(left.path(), "A");
        let b = make_device(right.path(), "B");
        let key = pair(&a, &b);
        pair(&b, &a);
        let (events, mut received) = mpsc::channel(64);
        let service = DropService::new(
            b,
            Arc::new(Inbox {
                folder: inbox.path().into(),
                events: events.clone(),
            }),
        );
        service.set_receiving(od::Receiving::Known);
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let listener = tokio::spawn(service.listen(socket));
        let source = left.path().join("image.jpg");
        let original = inbox.path().join("image.jpg");
        std::fs::write(&original, b"keep me").unwrap();
        std::fs::write(&source, b"picture bytes").unwrap();
        let (tx, rx) = mpsc::channel(4);
        transmit(a, (key, addr), vec![source], tx, rx, events)
            .await
            .expect("sent");
        let mut saved = false;
        while let Ok(event) = received.try_recv() {
            if event["kind"] == "saved" {
                saved = true;
            }
        }
        assert!(saved);
        assert_eq!(std::fs::read(original).unwrap(), b"keep me");
        assert!(
            inbox
                .path()
                .read_dir()
                .unwrap()
                .flatten()
                .any(|f| std::fs::read(f.path()).unwrap() == b"picture bytes")
        );
        listener.abort();
    }
}
