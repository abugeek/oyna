//! The viewer side of a session, a pairing and an old pinned-code connection.

use std::future::Future;
use std::time::Duration;

use oyna_core::{
    Message, PairedPeer, PairingSession, PairingTier, PeerVerification, SESSION_NONCE_LEN,
    client_config, once_server_name, pairing_channel_binding, pairing_server_name, peer_public_key,
    server_name, session_keys,
};
use oyna_pairing::{PairingKey, UpgradeIdentity, open_paired_auto};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::runtime::{confirm_and_finish, keep_paired};
use crate::{DeviceError, DeviceRuntime, PairingPrompt, frame};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const PAIRING_TIMEOUT: Duration = Duration::from_secs(150);

/// What a session's TLS connection proved and derived.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionSecrets {
    /// The host's identity key, which the trust store already knew.
    pub host_key: [u8; 32],
    /// Replaces the pairing token in the transport's media key derivation.
    pub media_secret: [u8; 32],
    /// The per-session nonce that goes with `media_secret`.
    pub media_nonce: [u8; SESSION_NONCE_LEN],
    /// Whether this session resumed via a TLS 1.3 session ticket.
    pub resumed: bool,
}

impl std::fmt::Debug for SessionSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSecrets").finish_non_exhaustive()
    }
}

/// Opens a session with a host this device trusts.
///
/// The configuration is this runtime's one device-session configuration, so a
/// reconnect after a blip resumes the TLS 1.3 session instead of running a full
/// handshake (plan 18 SC1).
///
/// TLS 1.3 reports success to the client before the host has checked the
/// client's certificate, so a host that does not know this device shows up as a
/// failure on the first read, not here.
pub async fn connect_session(
    stream: TcpStream,
    runtime: &DeviceRuntime,
) -> Result<(TlsStream<TcpStream>, SessionSecrets), DeviceError> {
    let peers = PeerVerification::Trusted(runtime.trust().clone());
    let config = runtime.sessions.client();
    let tls = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        TlsConnector::from(config).connect(server_name(), stream),
    )
    .await
    .map_err(|_| DeviceError::Timeout)??;
    let connection = tls.get_ref().1;
    // Rustls does not re-run its certificate verifier on a resumed handshake,
    // so the trust decision is made here, on every connection.
    let host_key = oyna_core::verify_peer(connection, &peers)?;
    let secrets = session_keys(&**connection)?;
    let resumed = connection.handshake_kind() == Some(rustls::HandshakeKind::Resumed);
    Ok((
        tls,
        SessionSecrets {
            host_key,
            media_secret: secrets.media_secret,
            media_nonce: secrets.nonce,
            resumed,
        },
    ))
}

/// Opens a one-off session with a host outside the trust store. The caller
/// must warn the person; nothing is stored and the host may only let it watch.
pub async fn connect_once(
    stream: TcpStream,
    runtime: &DeviceRuntime,
) -> Result<(TlsStream<TcpStream>, SessionSecrets), DeviceError> {
    let config = client_config(runtime.identity(), PeerVerification::AnyKeyForPairing)?;
    let tls = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        TlsConnector::from(config).connect(once_server_name(), stream),
    )
    .await
    .map_err(|_| DeviceError::Timeout)??;
    let connection = tls.get_ref().1;
    let host_key = peer_public_key(connection.peer_certificates())
        .ok_or(DeviceError::Protocol("no device certificate"))?;
    let secrets = session_keys(&**connection)?;
    tracing::warn!("one-off session with an untrusted host");
    Ok((
        tls,
        SessionSecrets {
            host_key,
            media_secret: secrets.media_secret,
            media_nonce: secrets.nonce,
            resumed: false,
        },
    ))
}

/// Pairs with a host that has an offer open. The person compares the code and
/// emblem through `prompt`; the host's person does the same.
pub async fn pair_with(
    stream: TcpStream,
    runtime: &DeviceRuntime,
    prompt: &dyn PairingPrompt,
) -> Result<PairedPeer, DeviceError> {
    Ok(pair_with_choice(stream, runtime, prompt).await?.0)
}

/// [`pair_with`], also returning the resolved [`PairingTier`].
///
/// Use this, not [`DeviceRuntime::is_once`], to decide what the app does
/// next: a host that was already stored keeps its stored trust after a
/// one-time pairing, so the store alone cannot tell the visit was one-time.
pub async fn pair_with_choice(
    stream: TcpStream,
    runtime: &DeviceRuntime,
    prompt: &dyn PairingPrompt,
) -> Result<(PairedPeer, PairingTier), DeviceError> {
    let (paired, mut tls) =
        tokio::time::timeout(PAIRING_TIMEOUT, run_pairing(stream, runtime, prompt))
            .await
            .map_err(|_| DeviceError::Timeout)??;
    wait_for_host(&mut tls).await;
    Ok(paired)
}

// The host drops TLS after storing us, which may require Windows Hello.
// Pairing already succeeded, so this best-effort wait has its own deadline.
async fn wait_for_host(tls: &mut TlsStream<TcpStream>) {
    // ignore-ok: EOF, read error, data and timeout all end the wait successfully.
    let _ = tokio::time::timeout(Duration::from_secs(60), tls.read(&mut [0])).await;
}

async fn run_pairing(
    stream: TcpStream,
    runtime: &DeviceRuntime,
    prompt: &dyn PairingPrompt,
) -> Result<((PairedPeer, PairingTier), TlsStream<TcpStream>), DeviceError> {
    let config = client_config(runtime.identity(), PeerVerification::AnyKeyForPairing)?;
    let mut tls = TlsConnector::from(config)
        .connect(pairing_server_name(), stream)
        .await?;
    let connection = tls.get_ref().1;
    let host_key = peer_public_key(connection.peer_certificates())
        .ok_or(DeviceError::Protocol("no device certificate"))?;
    let binding = pairing_channel_binding(&**connection)?;

    let identity = runtime.identity();
    let runtime_name = runtime.name();
    let (mut session, commit) = PairingSession::initiate_with_platform(
        identity,
        &runtime_name,
        runtime.platform(),
        binding,
    )?;
    frame::write(&mut tls, &commit.encode()).await?;

    let response = Message::decode(&frame::read(&mut tls).await?)?;
    match &response {
        Message::Response { public_key, .. } if *public_key == host_key => {}
        Message::Response { .. } => return Err(DeviceError::IdentityMismatch),
        Message::Reject => return Err(DeviceError::Declined),
        _ => return Err(DeviceError::Protocol("expected a response")),
    }
    let reveal = session
        .handle(identity, response)?
        .ok_or(DeviceError::Protocol("no reveal produced"))?;
    frame::write(&mut tls, &reveal.encode()).await?;
    tracing::debug!("pairing reveal sent");

    let (peer, tier) = confirm_and_finish(&mut tls, &mut session, runtime, prompt).await?;
    tracing::debug!(peer = %peer.name, ?tier, "pairing confirmed; keeping the device");
    // The viewer does not report its sessions to the trust store, so a
    // one-time host stays trusted here for the whole one-time lifetime; the
    // host decides when the visit is over.
    keep_paired(runtime, &peer, tier, oyna_core::ONCE_LIFETIME)?;
    tracing::debug!(peer = %peer.name, "paired device kept");
    Ok(((peer, tier), tls))
}

/// Pairs with a host using scan to pair. The phone read `payload` from the QR code.
pub async fn pair_with_scan(
    stream: TcpStream,
    runtime: &DeviceRuntime,
    payload: oyna_core::ScanPayload,
) -> Result<PairedPeer, DeviceError> {
    let (peer, mut tls) =
        tokio::time::timeout(PAIRING_TIMEOUT, run_scan_pairing(stream, runtime, payload))
            .await
            .map_err(|_| DeviceError::Timeout)??;
    wait_for_host(&mut tls).await;
    Ok(peer)
}

async fn run_scan_pairing(
    stream: TcpStream,
    runtime: &DeviceRuntime,
    payload: oyna_core::ScanPayload,
) -> Result<(PairedPeer, TlsStream<TcpStream>), DeviceError> {
    let config = client_config(runtime.identity(), PeerVerification::AnyKeyForPairing)?;
    let mut tls = TlsConnector::from(config)
        .connect(pairing_server_name(), stream)
        .await?;
    let connection = tls.get_ref().1;
    let host_key = peer_public_key(connection.peer_certificates())
        .ok_or(DeviceError::Protocol("no device certificate"))?;
    let binding = pairing_channel_binding(&**connection)?;

    let identity = runtime.identity();
    let runtime_name = runtime.name();
    let (mut session, commit) = PairingSession::initiate_scan_with_platform(
        identity,
        &runtime_name,
        runtime.platform(),
        binding,
        payload,
    )?;
    frame::write(&mut tls, &commit.encode()).await?;

    let response = Message::decode(&frame::read(&mut tls).await?)?;
    match &response {
        Message::Response { public_key, .. } if *public_key == host_key => {}
        Message::Response { .. } => return Err(DeviceError::IdentityMismatch),
        Message::Reject => return Err(DeviceError::Declined),
        _ => return Err(DeviceError::Protocol("expected a response")),
    }
    let reveal = session
        .handle(identity, response)?
        .ok_or(DeviceError::Protocol("no reveal produced"))?;
    frame::write(&mut tls, &reveal.encode()).await?;

    let proof = session
        .scan_proof_message()
        .ok_or(DeviceError::Protocol("no scan proof produced"))?;
    frame::write(&mut tls, &proof.encode()).await?;
    tracing::debug!("scan proof sent");

    // Wait for the host's Confirm (after the host user taps "Add <name>?")
    let host_confirm = Message::decode(&frame::read(&mut tls).await?)?;
    let phone_confirm = session
        .handle(identity, host_confirm)?
        .ok_or(DeviceError::Protocol("expected scanner confirm reply"))?;
    frame::write(&mut tls, &phone_confirm.encode()).await?;

    let peer = session
        .paired_peer()
        .ok_or(DeviceError::Protocol("pairing not finished"))?;
    let tier = session.tier().unwrap_or(PairingTier::Saved);
    keep_paired(runtime, &peer, tier, oyna_core::ONCE_LIFETIME)?;
    Ok((peer, tls))
}

/// Connects with an old long pairing code. When the host can upgrade, both
/// sides learn each other's identity and the second value is the host; the
/// caller can then drop the code and use [`connect_session`] from now on.
pub async fn connect_legacy<F, Fut>(
    connect: F,
    key: &PairingKey,
    runtime: &DeviceRuntime,
) -> Result<(TlsStream<TcpStream>, Option<PairedPeer>), DeviceError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = std::io::Result<TcpStream>>,
{
    let runtime_name = runtime.name();
    let me = UpgradeIdentity {
        identity: runtime.identity().as_ref(),
        name: &runtime_name,
        platform: runtime.platform(),
    };
    let (tls, outcome) = open_paired_auto(connect, key, Some(&me)).await?;
    let upgraded = match outcome {
        Some(outcome) => {
            runtime.add_upgraded(&outcome.peer, outcome.platform)?;
            Some(outcome.peer)
        }
        None => None,
    };
    Ok((tls, upgraded))
}
