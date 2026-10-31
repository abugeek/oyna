//! Wires `orchardpane-device` into the host: the Windows key store, the pairing
//! prompt and the acceptor.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use orchardpane_device::{DeviceRuntime, HostAcceptor, PairingPrompt, PairingRequest};
use orchardpane_pairing::HostIdentity;

use crate::consent;

/// Asks the person at this PC to compare the code, in a system dialog.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsPairingPrompt;

impl PairingPrompt for WindowsPairingPrompt {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                consent::ask_pairing(&request.peer_name, &request.digits)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "pairing prompt task failed; declining");
                false
            })
        })
    }
}

/// Builds the acceptor for a host: its identity and trust store live in
/// `device_dir`, sealed with DPAPI. `pairing_key_file` keeps old long-code
/// viewers working (and upgrading) until they have updated.
pub fn build_acceptor(
    device_dir: &Path,
    pairing_key_file: Option<&Path>,
    device_name: &str,
) -> Result<Arc<HostAcceptor>, String> {
    let runtime = DeviceRuntime::open_windows(device_dir, device_name)
        .map_err(|error| format!("device identity in {}: {error}", device_dir.display()))?;
    let legacy = pairing_key_file
        .map(HostIdentity::load_or_create)
        .transpose()
        .map_err(|error| format!("pairing identity: {error}"))?
        .map(Arc::new);
    Ok(Arc::new(HostAcceptor::new(
        Arc::new(runtime),
        legacy,
        Arc::new(WindowsPairingPrompt),
    )))
}
