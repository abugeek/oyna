//! One WinUI process, one Drop listener. No managed callbacks survive window teardown.
use crate::drop::Shared;
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};
use oyna_drop as od;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::{CString, c_char},
    net::SocketAddr,
    sync::{Arc, Mutex, Weak},
};
use tokio::{sync::mpsc, task::JoinSet};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Command {
    Power { value: u16 },
    Scan,
    Request { key: String, code: u8 },
    Answer { id: u64, yes: bool },
}
type Events = mpsc::Sender<Value>;
struct Bridge {
    shared: Weak<Shared>,
    prompts: Events,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Value>,
}
pub(super) type Targets = HashMap<String, (od::Key, SocketAddr)>;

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
    let Some(shared) = active() else {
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
        return shared
            .service
            .publish_shared(key, mode, &name, data)
            .map_or(-1, i32::from);
    }
    let Some((_, addr)) = shared.targets().get(&hex.to_ascii_uppercase()).copied() else {
        return -1;
    };
    let Ok(executor) = crate::session::runtime() else {
        return -1;
    };
    let client = shared.drop_device();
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

fn active() -> Option<Arc<Shared>> {
    BRIDGE.lock().ok()?.as_ref()?.shared.upgrade()
}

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
    u8::from(active().is_some_and(|s| s.service.claim_action(id)))
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

// The WinUI shell has one Drop handle. Share its runtime, listener and discovery
// results with the device actions panel, including its receiving policy.
pub(super) fn attach(shared: &Arc<Shared>, runtime: &tokio::runtime::Runtime) {
    let (commands, rx) = mpsc::channel(32);
    let (tx, events) = mpsc::channel(128);
    let shared = Arc::downgrade(shared);
    runtime.spawn(run(shared.clone(), rx, tx.clone()));
    if let Ok(mut guard) = BRIDGE.lock() {
        *guard = Some(Bridge {
            shared,
            commands,
            events,
            prompts: tx,
        });
    }
}

pub(super) fn detach(shared: &Arc<Shared>) {
    if let Ok(mut guard) = BRIDGE.lock()
        && guard
            .as_ref()
            .is_some_and(|b| b.shared.ptr_eq(&Arc::downgrade(shared)))
    {
        *guard = None;
    }
}

pub(super) fn prompt(id: u64, name: &str, code: u8) {
    if let Ok(guard) = BRIDGE.lock()
        && let Some(bridge) = guard.as_ref()
    {
        emit(
            &bridge.prompts,
            json!({"kind":"action","id":id,"name":name,"code":code}),
        );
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

fn emit(events: &Events, message: Value) {
    if events.try_send(message).is_err() {
        tracing::debug!("Drop UI queue unavailable");
    }
}
async fn run(shared: Weak<Shared>, mut commands: mpsc::Receiver<Command>, events: Events) {
    let mut reads = JoinSet::new();
    let mut requests = JoinSet::new();
    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            Some(Ok((key, value))) = reads.join_next() => {
                emit(&events, json!({"kind":"power", "key":key, "value":value}));
                continue;
            }
            Some(result) = requests.join_next() => {
                emit(&events,json!({"kind":"answer","yes":matches!(result,Ok(true))}));
                continue;
            }
        };
        let Some(shared) = shared.upgrade() else {
            break;
        };
        match command {
            None => break,
            Some(Command::Power { value }) => shared.service.set_battery(value),
            Some(Command::Answer { id, yes }) => {
                shared.service.answer(id, yes);
            }
            Some(Command::Scan) => {
                let targets = shared.targets();
                emit(
                    &events,
                    json!({"kind":"targets","keys":targets.keys().collect::<Vec<_>>()}),
                );
                if reads.is_empty() {
                    for (hex, (key, addr)) in targets {
                        let device = shared.drop_device();
                        reads.spawn(
                            async move { (hex, od::battery(&device, addr, key).await.ok()) },
                        );
                    }
                }
            }
            Some(Command::Request { key, code }) => {
                if let Some(&(key, addr)) = shared
                    .targets()
                    .get(&key.to_ascii_uppercase())
                    .filter(|_| requests.is_empty())
                {
                    let client = shared.drop_device();
                    requests.spawn(async move {
                        od::request_action(&client, addr, key, code)
                            .await
                            .unwrap_or(false)
                    });
                } else {
                    emit(&events, json!({"kind":"answer","yes":false}));
                }
            }
        }
    }
}
