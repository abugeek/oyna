//! A sans-IO TLS session for apps that own the socket themselves.
//!
//! `rustls` normally reads and writes the socket directly. Android, iOS and the
//! Apple hosts already have their own networking (or no TLS exporter), so they
//! cannot use `tokio-rustls`. [`StreamSession`] exposes the same handshake and
//! record layer as byte buffers instead:
//!
//! - [`StreamSession::client`] queues the ClientHello; send [`StreamSession::take_outgoing`].
//! - [`StreamSession::server`] takes the first ClientHello bytes and chooses the
//!   role from the TLS server name.
//! - [`StreamSession::receive`] feeds bytes from the network and returns bytes to write.
//! - [`StreamSession::read`] / [`StreamSession::send`] move application data.
//!
//! The native app keeps owning the TCP socket, timeouts and cancellation.

use std::io::{Read, Write};

use rustls::client::ClientConnection;
use rustls::pki_types::ServerName;
use rustls::server::Acceptor;
use rustls::{ClientConfig, Connection, ServerConfig};
use std::sync::Arc;

use super::{
    PAIRING_SERVER_NAME, PeerPolicy, PeerVerification, Resumption, SessionError, SessionKeys,
    pairing_channel_binding, peer_public_key, session_keys, upgrade_channel_binding, verify_peer,
};
use crate::identity::{Identity, PUBLIC_KEY_LEN};

/// Which side of the connection this session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRole {
    /// The viewer side: starts the handshake and verifies the host.
    Client,
    /// The host side: reads the ClientHello and answers.
    Server,
}

/// How much decrypted plaintext is kept for [`StreamSession::read`] before the
/// app has to drain it.
const MAX_PLAINTEXT: usize = 4 * 1024 * 1024;

/// A TLS connection moved by explicit byte buffers.
#[derive(Debug)]
pub struct StreamSession {
    connection: Connection,
    role: SessionRole,
    /// True when the connection carries a pairing exchange, which is the only
    /// one allowed to accept an unknown peer key.
    pairing: bool,
    /// True when the connection is a one-off request from an unknown device.
    once: bool,
    /// What the connection accepts, kept for the post-handshake re-check that
    /// a resumed handshake skips in rustls.
    peers: PeerVerification,
    plaintext: Vec<u8>,
}

impl StreamSession {
    /// Starts the viewer side. `pairing` selects the TLS server name and the
    /// "accept any well-formed key" verification; the pairing exchange itself
    /// still decides whether to trust the peer.
    pub fn client(
        identity: &Arc<Identity>,
        peers: PeerVerification,
        pairing: bool,
    ) -> Result<Self, SessionError> {
        Self::client_with(identity, peers, pairing, &Resumption::new())
    }

    /// [`StreamSession::client`] with a resumption store, so a reconnect to the
    /// same host can be a resumed handshake.
    pub fn client_with(
        identity: &Arc<Identity>,
        peers: PeerVerification,
        pairing: bool,
        resumption: &Resumption,
    ) -> Result<Self, SessionError> {
        let config: Arc<ClientConfig> =
            super::client_config_with(identity, peers.clone(), resumption)?;
        let name = if pairing {
            super::pairing_server_name()
        } else {
            super::server_name()
        };
        let connection = ClientConnection::new(config, name)?;
        Ok(Self {
            connection: Connection::Client(connection),
            role: SessionRole::Client,
            pairing,
            once: false,
            peers,
            plaintext: Vec::new(),
        })
    }

    /// Starts the viewer side of an old pinned-code connection. The caller has
    /// already checked the pairing code and built [`legacy_client_config`].
    ///
    /// [`legacy_client_config`]: super::legacy_client_config
    pub fn legacy_client(config: Arc<ClientConfig>) -> Result<Self, SessionError> {
        let name = ServerName::try_from(super::LEGACY_SERVER_NAME)
            .map_err(|_| SessionError::Tls(rustls::Error::General("server name".into())))?;
        let connection = ClientConnection::new(config, name)?;
        Ok(Self {
            connection: Connection::Client(connection),
            role: SessionRole::Client,
            pairing: false,
            once: false,
            peers: PeerVerification::AnyKeyForPairing,
            plaintext: Vec::new(),
        })
    }

    /// Starts the viewer side of a one-off access request. The host is not
    /// trusted by the store; the caller must warn the person and must not
    /// remember it.
    pub fn client_once(
        identity: &Arc<Identity>,
        peers: PeerVerification,
    ) -> Result<Self, SessionError> {
        let config: Arc<ClientConfig> = super::client_config(identity, peers.clone())?;
        let connection = ClientConnection::new(config, super::once_server_name())?;
        Ok(Self {
            connection: Connection::Client(connection),
            role: SessionRole::Client,
            pairing: false,
            once: true,
            peers,
            plaintext: Vec::new(),
        })
    }

    /// Accepts the host side from the first ClientHello bytes.
    ///
    /// Returns `Ok(None)` when more bytes are needed (a TCP read split the
    /// ClientHello). `trusted` is the host's normal session policy; the TLS
    /// server name decides whether this connection is a pairing (which accepts
    /// any well-formed key) or a session (which accepts only `trusted` peers).
    pub fn server(
        identity: &Arc<Identity>,
        trusted: Arc<dyn PeerPolicy>,
        client_hello: &[u8],
    ) -> Result<Option<Self>, SessionError> {
        Self::server_with(identity, trusted, client_hello, &Resumption::new())
    }

    /// [`StreamSession::server`] with a resumption store, so a trusted device
    /// that reconnects can resume instead of running the full handshake.
    pub fn server_with(
        identity: &Arc<Identity>,
        trusted: Arc<dyn PeerPolicy>,
        client_hello: &[u8],
        resumption: &Resumption,
    ) -> Result<Option<Self>, SessionError> {
        let mut acceptor = Acceptor::default();
        let mut cursor = client_hello;
        acceptor.read_tls(&mut cursor)?;
        let Some(accepted) = acceptor.accept().map_err(|(error, alert)| {
            // The alert is the bytes we would send; the error is what matters.
            let _ = alert;
            error
        })?
        else {
            return Ok(None);
        };
        let pairing = accepted.client_hello().server_name() == Some(PAIRING_SERVER_NAME);
        let once = accepted.client_hello().server_name() == Some(super::ONCE_SERVER_NAME);
        let peers = if pairing || once {
            PeerVerification::AnyKeyForPairing
        } else {
            PeerVerification::Trusted(trusted)
        };
        let config: Arc<ServerConfig> =
            super::server_config_with(identity, peers.clone(), resumption)?;
        let mut connection = accepted.into_connection(config).map_err(|(error, alert)| {
            let _ = alert;
            error
        })?;
        // The acceptor has consumed the ClientHello; process it so the
        // ServerHello (and the rest of the handshake) is queued.
        connection.process_new_packets()?;
        Ok(Some(Self {
            connection: Connection::Server(connection),
            role: SessionRole::Server,
            pairing,
            once,
            peers,
            plaintext: Vec::new(),
        }))
    }

    /// What the session accepts: true for the pairing server name.
    #[must_use]
    pub fn is_pairing(&self) -> bool {
        self.pairing
    }

    /// True when this connection is a one-off request from an unknown device.
    #[must_use]
    pub fn is_once(&self) -> bool {
        self.once
    }

    #[must_use]
    pub fn role(&self) -> SessionRole {
        self.role
    }

    /// True until both sides have finished the handshake.
    #[must_use]
    pub fn is_handshaking(&self) -> bool {
        match &self.connection {
            Connection::Client(connection) => connection.is_handshaking(),
            Connection::Server(connection) => connection.is_handshaking(),
        }
    }

    /// Bytes waiting for the socket, including the initial ClientHello.
    pub fn take_outgoing(&mut self) -> Result<Vec<u8>, SessionError> {
        let mut out = Vec::new();
        loop {
            let written = self.connection.write_tls(&mut out)?;
            if written == 0 {
                break;
            }
        }
        Ok(out)
    }

    /// Feeds bytes read from the socket and returns the bytes to write back.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<u8>, SessionError> {
        let mut input = bytes;
        while !input.is_empty() {
            let read = self.connection.read_tls(&mut input)?;
            if read == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            // Process after every read: rustls's deframer buffer holds only a
            // few KiB, and a 16 KiB socket read would otherwise overflow it
            // before any of it is decoded.
            self.connection.process_new_packets()?;
            self.drain_plaintext()?;
        }
        self.take_outgoing()
    }

    /// Encrypts application data and returns the records to write.
    ///
    /// Large frames can fill rustls' record buffer in one call, so write in
    /// chunks and drain the encrypted records between them. The app's socket
    /// write must happen promptly after each call to keep the buffer clear.
    pub fn send(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, SessionError> {
        let mut outgoing = Vec::new();
        let mut remaining = plaintext;
        while !remaining.is_empty() {
            let written = self.connection.writer().write(remaining)?;
            if written == 0 {
                return Err(rustls::Error::General(
                    "the TLS send buffer is full; write the records first".into(),
                )
                .into());
            }
            remaining = &remaining[written..];
            outgoing.extend(self.take_outgoing()?);
        }
        if outgoing.is_empty() {
            outgoing = self.take_outgoing()?;
        }
        Ok(outgoing)
    }

    /// Takes up to `max` bytes of decrypted application data.
    #[must_use]
    pub fn read(&mut self, max: usize) -> Vec<u8> {
        let count = max.min(self.plaintext.len());
        self.plaintext.drain(..count).collect()
    }

    /// The identity key the peer proved it holds, re-checked against the
    /// policy this session was built with.
    ///
    /// Rustls does not re-run its certificate verifier on a resumed handshake,
    /// so an app must call this after every handshake before it trusts the
    /// connection (see [`super::verify_peer`]). The key itself comes from the
    /// ticket on a resumed session, so a revoked device is refused here.
    ///
    /// # Errors
    ///
    /// The same as [`super::verify_peer`].
    pub fn verify_peer(&self) -> Result<[u8; PUBLIC_KEY_LEN], SessionError> {
        match &self.connection {
            Connection::Client(connection) => verify_peer(connection, &self.peers),
            Connection::Server(connection) => verify_peer(connection, &self.peers),
        }
    }

    /// The identity key the peer proved it holds, once the handshake has
    /// processed its certificate.
    #[must_use]
    pub fn peer_public_key(&self) -> Option<[u8; PUBLIC_KEY_LEN]> {
        match &self.connection {
            Connection::Client(connection) => peer_public_key(connection.peer_certificates()),
            Connection::Server(connection) => peer_public_key(connection.peer_certificates()),
        }
    }

    /// The pairing transcript's channel binding. Only valid after the handshake.
    pub fn pairing_binding(&self) -> Result<[u8; 32], SessionError> {
        match &self.connection {
            Connection::Client(connection) => pairing_channel_binding(connection),
            Connection::Server(connection) => pairing_channel_binding(connection),
        }
    }

    /// The long-code upgrade binding. Only valid after the handshake.
    pub fn upgrade_binding(&self) -> Result<[u8; 32], SessionError> {
        match &self.connection {
            Connection::Client(connection) => upgrade_channel_binding(connection),
            Connection::Server(connection) => upgrade_channel_binding(connection),
        }
    }

    /// The media secret and nonce. Only valid after the handshake.
    pub fn session_keys(&self) -> Result<SessionKeys, SessionError> {
        match &self.connection {
            Connection::Client(connection) => session_keys(connection),
            Connection::Server(connection) => session_keys(connection),
        }
    }

    fn drain_plaintext(&mut self) -> Result<(), SessionError> {
        loop {
            let mut buffer = [0u8; 8192];
            match self.connection.reader().read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(read) => {
                    if self.plaintext.len() + read > MAX_PLAINTEXT {
                        return Err(rustls::Error::General(
                            "the peer sent more data than the app read".into(),
                        )
                        .into());
                    }
                    self.plaintext.extend_from_slice(&buffer[..read]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
    }
}
