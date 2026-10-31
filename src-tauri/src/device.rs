//! The desktop app's device identity, used for both hosting and viewing.
//!
//! One [`DeviceRuntime`] is shared by the host acceptor and the viewer, so a
//! device paired while hosting is the same device that later opens sessions.
//! The private key and trust store live under the app data directory and are
//! sealed by [`orchardpane_device::DpapiKeyStore`] on Windows.
//!
//! Pairing from the viewer is a two-step UI flow: [`pair_orchard_device`]
//! emits `device-pairing-request` with the code and emblem, and the person
//! answers with [`answer_device_pairing`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use orchardpane_core::Emblem;
use orchardpane_device::{pair_with, DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

/// How long the person gets to compare the two screens from the viewer side.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(140);
/// Establishing TCP is local-network fast; TLS adds the rest.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The app's shared device runtime and the pending viewer-side pairing answer.
#[derive(Debug, Default)]
pub(crate) struct DeviceState {
    runtime: Mutex<Option<Arc<DeviceRuntime>>>,
    answer: Arc<Mutex<Option<oneshot::Sender<PairingAnswer>>>>,
}

/// What the viewer shows while a pairing is being confirmed.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevicePairingRequestEvent {
    pub(crate) peer_name: String,
    pub(crate) digits: String,
    pub(crate) shapes: [u8; 4],
    pub(crate) colors: [u8; 4],
}

/// The device this app just paired with.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairedDeviceInfo {
    pub(crate) name: String,
    pub(crate) device_id: String,
}

/// One device in this installation's group, for the sharing panel.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct TrustedDeviceInfo {
    pub(crate) public_key: Vec<u8>,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) view: bool,
    pub(crate) control: bool,
    pub(crate) clipboard: bool,
    pub(crate) files: bool,
    /// Present when another device introduced this one.
    pub(crate) introduced: bool,
}

fn device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "OrchardPane".to_string())
}

impl DeviceState {
    /// Opens the identity and trust store on first use.
    pub(crate) fn runtime(&self, app: &AppHandle) -> Result<Arc<DeviceRuntime>, String> {
        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut slot = self
            .runtime
            .lock()
            .map_err(|_| "device state poisoned".to_string())?;
        if let Some(runtime) = slot.as_ref() {
            return Ok(Arc::clone(runtime));
        }

        let directory = app
            .path()
            .app_data_dir()
            .map_err(|error| format!("app data directory: {error}"))?
            .join("device");
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("create {}: {error}", directory.display()))?;

        #[cfg(target_os = "windows")]
        {
            let runtime = Arc::new(
                DeviceRuntime::open_windows(&directory, &device_name())
                    .map_err(|error| format!("device identity: {error}"))?,
            );
            *slot = Some(Arc::clone(&runtime));
            Ok(runtime)
        }

        #[cfg(not(target_os = "windows"))]
        {
            Err(format!(
                "device identities are not available on this platform yet (needs {})",
                directory.display()
            ))
        }
    }
}

struct ViewerPairingPrompt {
    app: AppHandle,
    answer: Arc<Mutex<Option<oneshot::Sender<PairingAnswer>>>>,
}

impl PairingPrompt for ViewerPairingPrompt {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            let emblem = Emblem::from_seed(&request.emblem_seed);
            let payload = DevicePairingRequestEvent {
                peer_name: request.peer_name,
                digits: request.digits,
                shapes: emblem.shapes,
                colors: emblem.colors,
            };
            let (tx, rx) = oneshot::channel();
            let registered = match self.answer.lock() {
                Ok(mut slot) => {
                    *slot = Some(tx);
                    true
                }
                Err(_) => false,
            };
            if !registered {
                tracing::warn!("device pairing state poisoned; declining");
                return PairingAnswer::Reject;
            }
            if let Err(error) = self.app.emit("device-pairing-request", payload) {
                tracing::warn!(%error, "could not show the pairing code");
                if let Ok(mut slot) = self.answer.lock() {
                    slot.take();
                }
                return PairingAnswer::Reject;
            }
            match tokio::time::timeout(PROMPT_TIMEOUT, rx).await {
                Ok(Ok(answer)) => answer,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "the pairing prompt was dropped; declining");
                    PairingAnswer::Reject
                }
                Err(_) => {
                    tracing::warn!("the pairing prompt timed out; declining");
                    if let Ok(mut slot) = self.answer.lock() {
                        slot.take();
                    }
                    PairingAnswer::Reject
                }
            }
        })
    }
}

/// Pairs this desktop with a host that has an offer open. The person compares
/// the code in the app with the one on the host's screen.
#[tauri::command]
pub(crate) async fn pair_orchard_device(
    app: AppHandle,
    state: tauri::State<'_, DeviceState>,
    host: String,
    port: u16,
) -> Result<PairedDeviceInfo, String> {
    let runtime = state.runtime(&app)?;
    let address = format!("{host}:{port}");
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(&address))
        .await
        .map_err(|_| format!("connect to {address}: timed out"))?
        .map_err(|error| format!("connect to {address}: {error}"))?;
    stream
        .set_nodelay(true)
        .map_err(|error| format!("set TCP_NODELAY: {error}"))?;

    let prompt = ViewerPairingPrompt {
        app: app.clone(),
        answer: Arc::clone(&state.answer),
    };
    let result = pair_with(stream, &runtime, &prompt).await;
    if let Ok(mut slot) = state.answer.lock() {
        slot.take();
    }
    let peer = result.map_err(|error| format!("pairing with {address}: {error}"))?;
    tracing::info!(%address, device = %peer.name, "paired with a device");
    Ok(PairedDeviceInfo {
        name: peer.name,
        device_id: peer.device_id.to_string(),
    })
}

/// Whether the open compare prompt is accepted.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn answer_device_pairing(
    state: tauri::State<'_, DeviceState>,
    choice: String,
    digits: Option<String>,
) -> Result<(), String> {
    let answer = match choice.as_str() {
        "accept" => PairingAnswer::Accept,
        "show" => PairingAnswer::ShowOnly,
        "type" => PairingAnswer::EnterCode(digits.unwrap_or_default()),
        _ => PairingAnswer::Reject,
    };
    let sender = state
        .answer
        .lock()
        .map_err(|_| "device state poisoned".to_string())?
        .take();
    match sender {
        Some(sender) => sender
            .send(answer)
            .map_err(|_| "the pairing prompt is gone".to_string()),
        None => Err("no pairing prompt is open".to_string()),
    }
}

/// The devices this installation trusts, for the sharing panel.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn list_device_trust(
    app: AppHandle,
    state: tauri::State<'_, DeviceState>,
) -> Result<Vec<TrustedDeviceInfo>, String> {
    let runtime = state.runtime(&app)?;
    let trust = runtime
        .trust()
        .lock()
        .map_err(|_| "device state poisoned".to_string())?;
    Ok(trust
        .devices()
        .into_iter()
        .map(|device| TrustedDeviceInfo {
            public_key: device.public_key.to_vec(),
            name: device.name,
            platform: format!("{:?}", device.platform),
            view: device
                .permissions
                .contains(orchardpane_core::Permissions::VIEW),
            control: device
                .permissions
                .contains(orchardpane_core::Permissions::CONTROL),
            clipboard: device
                .permissions
                .contains(orchardpane_core::Permissions::CLIPBOARD),
            files: device
                .permissions
                .contains(orchardpane_core::Permissions::FILES),
            introduced: device.introduced_by.is_some(),
        })
        .collect())
}

/// Revokes a device here. The signed record is sent to the rest of the group
/// on their next session.
///
/// Async and off the UI thread: revoking asks for Windows Hello, and joining
/// the WinRT prompt on the main thread deadlocks the whole window.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub(crate) async fn revoke_device(
    app: AppHandle,
    state: tauri::State<'_, DeviceState>,
    public_key: Vec<u8>,
) -> Result<(), String> {
    let key: [u8; 32] = public_key
        .as_slice()
        .try_into()
        .map_err(|_| "a device key must be 32 bytes".to_string())?;
    let runtime = state.runtime(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let record = {
            let mut trust = runtime
                .trust()
                .lock()
                .map_err(|_| "device state poisoned".to_string())?;
            trust
                .revoke(&key, runtime.identity(), now)
                .map_err(|error| format!("revoke: {error}"))?
        };
        tracing::info!(bytes = record.encode().len(), "device revoked");
        Ok(())
    })
    .await
    .map_err(|error| format!("revoke task: {error}"))?
}
