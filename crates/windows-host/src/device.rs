//! Wires `oyna-device` into the host: the Windows key store, the pairing
//! prompt and the acceptor.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use oyna_core::{Emblem, PairingTier};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_pairing::HostIdentity;

use crate::consent;

/// Asks the person at this PC to compare the code, in a system dialog.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsPairingPrompt {
    /// Show the code and wait for the other device to type it instead of
    /// comparing.
    pub show_only: bool,
}

impl PairingPrompt for WindowsPairingPrompt {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            let emblem = Emblem::from_seed(&request.emblem_seed);
            let reply = tokio::task::spawn_blocking(move || {
                consent::ask_pairing(
                    &request.peer_name,
                    &request.digits,
                    &emblem.shapes,
                    &emblem.colors,
                )
            })
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "pairing prompt task failed; declining");
                consent::PairingReply::Reject
            });
            match reply {
                consent::PairingReply::Reject => PairingAnswer::Reject,
                _ if self.show_only => PairingAnswer::ShowOnly,
                consent::PairingReply::Saved => PairingAnswer::Accept(PairingTier::Saved),
                consent::PairingReply::Mine => PairingAnswer::Accept(PairingTier::Mine),
                consent::PairingReply::Once => PairingAnswer::Accept(PairingTier::Once),
            }
        })
    }
}

/// Builds the host acceptor around an existing [`DeviceRuntime`], so a host
/// and viewer running in the same process share one identity and trust store.
pub fn prepare_with_runtime(runtime: Arc<DeviceRuntime>) -> Arc<HostAcceptor> {
    build_acceptor_with_runtime(runtime, None, false)
}

/// Builds the acceptor for a host: its identity and trust store live in
/// `device_dir`, sealed with DPAPI. `pairing_key_file` keeps old long-code
/// viewers working (and upgrading) until they have updated.
pub fn build_acceptor(
    device_dir: &Path,
    pairing_key_file: Option<&Path>,
    device_name: &str,
    show_only: bool,
) -> Result<Arc<HostAcceptor>, String> {
    let runtime = DeviceRuntime::open_windows(device_dir, device_name)
        .map_err(|error| format!("device identity in {}: {error}", device_dir.display()))?;
    let legacy = pairing_key_file
        .map(HostIdentity::load_or_create)
        .transpose()
        .map_err(|error| format!("pairing identity: {error}"))?
        .map(Arc::new);
    Ok(build_acceptor_with_runtime(
        Arc::new(runtime),
        legacy,
        show_only,
    ))
}

fn build_acceptor_with_runtime(
    runtime: Arc<DeviceRuntime>,
    legacy: Option<Arc<HostIdentity>>,
    show_only: bool,
) -> Arc<HostAcceptor> {
    Arc::new(HostAcceptor::new(
        runtime,
        legacy,
        Arc::new(WindowsPairingPrompt { show_only }),
    ))
}
