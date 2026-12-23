//! The host side: tells a connection's purpose from its TLS server name.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_core::{
    DROP_NEARBY_SERVER_NAME, DROP_SERVER_NAME, GateError, Message, ONCE_SERVER_NAME, OfferGate,
    PAIRING_SERVER_NAME, PUBLIC_KEY_LEN, PairedPeer, PairingSession, PeerVerification, SERVER_NAME,
    SESSION_NONCE_LEN, ScanOfferManager, ScanPayload, SessionKeys, TrustedDevice,
    pairing_channel_binding, peer_public_key, server_config, server_config_with, session_keys,
    stream_session_keys, upgrade_channel_binding, verify_peer,
};
use oyna_pairing::{HostIdentity, UpgradeIdentity, authenticate_upgradable_server};
use rustls::server::Acceptor;
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;
use tokio_rustls::{LazyConfigAcceptor, StartHandshake};

use crate::runtime::{confirm_and_finish, keep_paired};
use crate::{DeviceError, DeviceRuntime, PairingPrompt, frame};

/// How long a client gets to finish a TLS handshake or the pinned-code check.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// A pairing waits for two people, so it gets longer.
const PAIRING_TIMEOUT: Duration = Duration::from_secs(150);

/// A trusted device opened a session.
#[derive(Debug)]
pub struct SessionAccepted {
    pub stream: TlsStream<TcpStream>,
    pub peer: TrustedDevice,
    /// Replaces the pairing token in the transport's media key derivation.
    pub media_secret: [u8; 32],
    /// The per-session nonce that goes with `media_secret`; it takes the place
    /// of the host-generated nonce sent in the hello ack.
    pub media_nonce: [u8; SESSION_NONCE_LEN],
    /// Whether this session resumed via a TLS 1.3 session ticket.
    pub resumed: bool,
}

impl SessionAccepted {
    /// The media keys one extra display stream uses (plan 16 MD2).
    ///
    /// Derived from the same TLS exporter as [`SessionAccepted::media_secret`],
    /// with the label `"oyna opv2 stream" || stream_id`, so two streams never
    /// share a key or a nonce space. Stream ids are 1..=3; stream 0 is this
    /// session itself and uses `media_secret`.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Session`] when the handshake is not complete or the
    /// stream id is outside 1..=3.
    pub fn stream_keys(&self, stream_id: u8) -> Result<SessionKeys, DeviceError> {
        Ok(stream_session_keys(&**self.stream.get_ref().1, stream_id)?)
    }
}

/// An old pinned-code client passed the token check.
#[derive(Debug)]
pub struct LegacyAccepted {
    pub stream: TlsStream<TcpStream>,
    /// The pairing token, for the transport's media key derivation.
    pub token: [u8; 32],
    /// Set when the client upgraded to a device identity on this connection.
    pub upgraded: Option<PairedPeer>,
}

/// A device outside the group asked for one-off access. Its key is not stored.
#[derive(Debug)]
pub struct OneOffAccepted {
    pub stream: TlsStream<TcpStream>,
    pub peer_key: [u8; PUBLIC_KEY_LEN],
    pub media_secret: [u8; 32],
    pub media_nonce: [u8; SESSION_NONCE_LEN],
}

impl OneOffAccepted {
    /// [`SessionAccepted::stream_keys`] for a one-off visitor's connection.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Session`] when the handshake is not complete or the
    /// stream id is outside 1..=3.
    pub fn stream_keys(&self, stream_id: u8) -> Result<SessionKeys, DeviceError> {
        Ok(stream_session_keys(&**self.stream.get_ref().1, stream_id)?)
    }
}

/// A Drop connection whose handshake has **not** run yet.
///
/// `oyna-drop` decides whether this device receives at all before it answers,
/// so nothing is proved about the peer here. Letting go of this value closes
/// the connection, which is what a host without Drop does.
pub struct DropAccepted {
    pub start: StartHandshake<TcpStream>,
    /// The peer asked for the "everyone nearby" name.
    pub nearby: bool,
}

impl std::fmt::Debug for DropAccepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropAccepted")
            .field("nearby", &self.nearby)
            .finish_non_exhaustive()
    }
}

/// What an accepted connection turned out to be.
#[derive(Debug)]
pub enum Accepted {
    Session(SessionAccepted),
    /// A pairing completed; there is nothing more to serve on this connection.
    Paired(PairedPeer),
    /// An unknown device asked for one-off access; the host must ask its person.
    OneOff(OneOffAccepted),
    Legacy(LegacyAccepted),
    /// Someone wants to send files; see [`DropAccepted`].
    Drop(Box<DropAccepted>),
}

#[derive(Debug, Default)]
struct OfferState {
    gate: Option<OfferGate>,
    explicit: bool,
}

/// Accepts connections on a host.
pub struct HostAcceptor {
    runtime: Arc<DeviceRuntime>,
    legacy: Option<Arc<HostIdentity>>,
    prompt: Arc<dyn PairingPrompt>,
    offer: Mutex<OfferState>,
    scan_offer: Mutex<Option<ScanOfferManager>>,
}

impl std::fmt::Debug for HostAcceptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostAcceptor")
            .field("legacy", &self.legacy.is_some())
            .finish_non_exhaustive()
    }
}

impl HostAcceptor {
    /// `legacy` is the host's long-code identity, kept while old viewers still
    /// connect with it; `None` refuses them.
    #[must_use]
    pub fn new(
        runtime: Arc<DeviceRuntime>,
        legacy: Option<Arc<HostIdentity>>,
        prompt: Arc<dyn PairingPrompt>,
    ) -> Self {
        Self {
            runtime,
            legacy,
            prompt,
            offer: Mutex::new(OfferState::default()),
            scan_offer: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn runtime(&self) -> &Arc<DeviceRuntime> {
        &self.runtime
    }

    /// Lets a new device pair for the next two minutes.
    pub fn open_pairing_offer(&self) {
        if let Ok(mut offer) = self.offer.lock() {
            offer.gate = Some(OfferGate::new(Instant::now()));
            offer.explicit = true;
            tracing::info!("pairing offer opened");
        }
    }

    pub fn close_pairing_offer(&self) {
        if let Ok(mut offer) = self.offer.lock() {
            offer.gate = None;
            offer.explicit = false;
        }
    }

    /// Opens a scan offer for devices scanning the host's QR code.
    pub fn open_scan_offer(
        &self,
        addresses: Vec<String>,
        base_url: Option<String>,
    ) -> Result<ScanPayload, DeviceError> {
        let mut host_pk = [0u8; PUBLIC_KEY_LEN];
        host_pk.copy_from_slice(self.runtime.identity().public_key());
        let mgr = ScanOfferManager::new(Instant::now(), host_pk, addresses, base_url)?;
        let payload = mgr.current_payload();
        if let Ok(mut offer) = self.scan_offer.lock() {
            *offer = Some(mgr);
            tracing::info!("scan pairing offer opened");
        }
        Ok(payload)
    }

    /// The payload of the scan offer that is open, if one is.
    ///
    /// A shell redraws its QR code from this: the offer rotates every 30 s, and
    /// a code that has rotated is a code a phone would refuse.
    #[must_use]
    pub fn current_scan_payload(&self) -> Option<ScanPayload> {
        let mut offer = self.scan_offer.lock().ok()?;
        let mgr = offer.as_mut()?;
        if mgr.rotate_if_due(Instant::now()).is_err() {
            *offer = None;
            return None;
        }
        Some(mgr.current_payload())
    }

    pub fn close_scan_offer(&self) {
        if let Ok(mut offer) = self.scan_offer.lock() {
            *offer = None;
        }
    }

    /// Whether a manual/QR pairing offer was explicitly opened and is still active.
    #[must_use]
    pub fn pairing_offer_open(&self) -> bool {
        self.offer.lock().is_ok_and(|offer| {
            offer.explicit
                && offer
                    .gate
                    .as_ref()
                    .is_some_and(|gate| gate.check(Instant::now()).is_ok())
        }) || self.scan_offer.lock().is_ok_and(|offer| {
            offer
                .as_ref()
                .is_some_and(|mgr| mgr.gate().check(Instant::now()).is_ok())
        })
    }

    /// How many devices this host trusts.
    #[must_use]
    pub fn trusted_device_count(&self) -> usize {
        self.runtime
            .trust()
            .lock()
            .map_or(0, |trust| trust.devices().len())
    }

    fn check_offer(&self) -> Result<(), DeviceError> {
        let now = Instant::now();
        let mut offer = self.offer.lock().map_err(|_| DeviceError::NoOffer)?;
        match offer.gate.as_ref().map(|gate| gate.check(now)) {
            None | Some(Err(GateError::Expired | GateError::Used)) => {
                offer.gate = Some(OfferGate::new(now));
                offer.explicit = false;
            }
            Some(Ok(())) => {}
            Some(Err(err @ GateError::LockedOut { .. })) => {
                return Err(DeviceError::Offer(err));
            }
        }
        Ok(())
    }

    fn check_scan_offer(&self) -> Result<(), DeviceError> {
        let offer = self.scan_offer.lock().map_err(|_| DeviceError::NoOffer)?;
        offer
            .as_ref()
            .ok_or(DeviceError::NoOffer)?
            .gate()
            .check(Instant::now())?;
        Ok(())
    }

    fn note_rejection(&self) {
        if let Ok(mut offer) = self.offer.lock()
            && let Some(gate) = offer.gate.as_mut()
        {
            gate.record_rejection(Instant::now());
        }
    }

    fn consume_offer(&self) {
        if let Ok(mut offer) = self.offer.lock() {
            if let Some(gate) = offer.gate.as_mut() {
                gate.consume();
            }
            offer.explicit = false;
        }
    }

    /// Works out what the connection is and completes it.
    pub async fn accept(&self, stream: TcpStream) -> Result<Accepted, DeviceError> {
        let start = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            LazyConfigAcceptor::new(Acceptor::default(), stream),
        )
        .await
        .map_err(|_| DeviceError::Timeout)??;
        let name = start.client_hello().server_name().map(str::to_owned);
        match name.as_deref() {
            Some(SERVER_NAME) => self.accept_session(start).await,
            Some(PAIRING_SERVER_NAME) => self.accept_pairing(start).await,
            Some(ONCE_SERVER_NAME) => self.accept_once(start).await,
            Some(name @ (DROP_SERVER_NAME | DROP_NEARBY_SERVER_NAME)) => {
                let nearby = name == DROP_NEARBY_SERVER_NAME;
                Ok(Accepted::Drop(Box::new(DropAccepted { start, nearby })))
            }
            _ => self.accept_legacy(start).await,
        }
    }

    /// Accepts an unknown device that wants one-off access. The caller asks the
    /// host's person and serves it read-only without storing its key.
    async fn accept_once(&self, start: StartHandshake<TcpStream>) -> Result<Accepted, DeviceError> {
        let config = server_config(self.runtime.identity(), PeerVerification::AnyKeyForPairing)?;
        let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, start.into_stream(config))
            .await
            .map_err(|_| DeviceError::Timeout)??;
        let connection = tls.get_ref().1;
        let peer_key = peer_public_key(connection.peer_certificates())
            .ok_or(DeviceError::Protocol("no device certificate"))?;
        let secrets = session_keys(&**connection)?;
        Ok(Accepted::OneOff(OneOffAccepted {
            stream: tls,
            peer_key,
            media_secret: secrets.media_secret,
            media_nonce: secrets.nonce,
        }))
    }

    async fn accept_session(
        &self,
        start: StartHandshake<TcpStream>,
    ) -> Result<Accepted, DeviceError> {
        let peers = PeerVerification::Trusted(self.runtime.trust().clone());
        // The runtime's ticket store is shared by every connection, so a
        // trusted device that reconnects after a blip resumes instead of
        // running the full handshake (plan 18 SC1).
        let config = server_config_with(
            self.runtime.identity(),
            peers.clone(),
            self.runtime.resumption(),
        )?;
        let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, start.into_stream(config))
            .await
            .map_err(|_| DeviceError::Timeout)??;
        let connection = tls.get_ref().1;
        // Rustls skips its client-certificate verifier on a resumed handshake,
        // so the key is checked again here; the certificate itself is restored
        // from the ticket.
        let key = verify_peer(connection, &peers)?;
        let secrets = session_keys(&**connection)?;
        // The key was trusted during the handshake; it may have been revoked
        // since, so look it up again.
        let peer = {
            let mut trust = oyna_core::lock_trust(self.runtime.trust())?;
            let peer = trust
                .device(&key)
                .cloned()
                .ok_or(DeviceError::NotPermitted)?;
            if !trust.is_once(&key)
                && let Err(error) = trust.touch(&key, crate::runtime::now_secs())
            {
                tracing::warn!(%error, "could not record last_seen for peer");
            }
            peer
        };
        let resumed = connection.handshake_kind() == Some(rustls::HandshakeKind::Resumed);
        Ok(Accepted::Session(SessionAccepted {
            stream: tls,
            peer,
            media_secret: secrets.media_secret,
            media_nonce: secrets.nonce,
            resumed,
        }))
    }

    async fn accept_pairing(
        &self,
        start: StartHandshake<TcpStream>,
    ) -> Result<Accepted, DeviceError> {
        let mut is_scan = false;
        let result = tokio::time::timeout(PAIRING_TIMEOUT, self.run_pairing(start, &mut is_scan))
            .await
            .map_err(|_| DeviceError::Timeout)
            .and_then(|inner| inner);
        // Only account against the code-compare offer gate when this was a
        // code-compare attempt; scan-pairing manages its own `scan_offer` gate.
        if !is_scan {
            match &result {
                Ok(_) => self.consume_offer(),
                Err(error) => {
                    tracing::warn!(%error, "pairing attempt failed");
                    self.note_rejection();
                }
            }
        } else if let Err(error) = &result {
            tracing::warn!(%error, "scan pairing attempt failed");
        }
        result.map(Accepted::Paired)
    }

    async fn run_pairing(
        &self,
        start: StartHandshake<TcpStream>,
        is_scan_out: &mut bool,
    ) -> Result<PairedPeer, DeviceError> {
        let config = server_config(self.runtime.identity(), PeerVerification::AnyKeyForPairing)?;
        let mut tls = start.into_stream(config).await?;
        let connection = tls.get_ref().1;
        let tls_key = peer_public_key(connection.peer_certificates())
            .ok_or(DeviceError::Protocol("no device certificate"))?;
        let binding = pairing_channel_binding(&**connection)?;

        let commit = Message::decode(&frame::read(&mut tls).await?)?;
        match &commit {
            Message::Commit { public_key, .. } if *public_key == tls_key => {}
            Message::Commit { .. } => return Err(DeviceError::IdentityMismatch),
            _ => return Err(DeviceError::Protocol("expected a commit")),
        }
        let is_scan = matches!(
            &commit,
            Message::Commit {
                offer_id: Some(_),
                ..
            }
        );
        *is_scan_out = is_scan;
        if is_scan {
            self.check_scan_offer()?;
        } else {
            self.check_offer()?;
        }
        let runtime_name = self.runtime.name();
        let (mut session, response) = PairingSession::respond_with_platform(
            self.runtime.identity(),
            &runtime_name,
            self.runtime.platform(),
            binding,
            commit,
        )?;
        frame::write(&mut tls, &response.encode()).await?;
        let reveal = Message::decode(&frame::read(&mut tls).await?)?;
        session.handle(self.runtime.identity(), reveal)?;

        if is_scan {
            let proof_msg = Message::decode(&frame::read(&mut tls).await?)?;
            session.handle(self.runtime.identity(), proof_msg)?;
            let offer_id = session.offer_id().ok_or(DeviceError::NoOffer)?;
            let transcript = session
                .transcript()
                .ok_or(DeviceError::Protocol("no transcript"))?;
            let mac = session
                .received_scan_proof()
                .ok_or(DeviceError::Protocol("no scan proof"))?;
            let mut scan_lock = self.scan_offer.lock().map_err(|_| DeviceError::NoOffer)?;
            let mgr = scan_lock.as_mut().ok_or(DeviceError::NoOffer)?;
            let secret = mgr.verify_proof(Instant::now(), &offer_id, &transcript, &mac)?;
            if let Err(err) = session.verify_scan_proof(&secret) {
                mgr.record_rejection(Instant::now());
                return Err(err.into());
            }
        }

        let (peer, tier) =
            confirm_and_finish(&mut tls, &mut session, &self.runtime, &*self.prompt).await?;
        // A one-time visitor has two minutes to open its session; the engine
        // holds the trust while that session runs.
        keep_paired(&self.runtime, &peer, tier, oyna_core::ONCE_START_WINDOW)?;
        Ok(peer)
    }

    async fn accept_legacy(
        &self,
        start: StartHandshake<TcpStream>,
    ) -> Result<Accepted, DeviceError> {
        let legacy = self.legacy.clone().ok_or(DeviceError::UnknownName)?;
        let config = Arc::new(legacy.server_config()?);
        let mut tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, start.into_stream(config))
            .await
            .map_err(|_| DeviceError::Timeout)??;
        let binding = upgrade_channel_binding(&**tls.get_ref().1)?;
        let runtime_name = self.runtime.name();
        let me = UpgradeIdentity {
            identity: self.runtime.identity().as_ref(),
            name: &runtime_name,
            platform: self.runtime.platform(),
        };
        let outcome = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            authenticate_upgradable_server(&mut tls, legacy.pairing_key(), Some(&me), binding),
        )
        .await
        .map_err(|_| DeviceError::Timeout)??;
        let upgraded = match outcome {
            Some(outcome) => {
                self.runtime.add_upgraded(&outcome.peer, outcome.platform)?;
                Some(outcome.peer)
            }
            None => None,
        };
        Ok(Accepted::Legacy(LegacyAccepted {
            stream: tls,
            token: *legacy.pairing_key().token(),
            upgraded,
        }))
    }
}
