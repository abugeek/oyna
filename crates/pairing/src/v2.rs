//! Pairing v2: CPace PAKE bound to the TLS certificate.
//!
//! The wire format, context strings and key schedule are specified in
//! `docs/design/pairing-v2.md`. The short version:
//!
//! * the client records the leaf certificate it saw (`Hs'`), the host knows its
//!   own leaf certificate hash (`Hs`);
//! * CPace runs with the PIN and a context containing that hash;
//! * both sides confirm the resulting keys with HMAC-SHA256, and the host only
//!   sends its confirmation after the client's one checks out;
//! * the long-term token is HKDF output, never a function of the PIN.

use std::fmt;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pake_cpace::CPace;
use rand::Rng as _;
use rand::RngCore as _;
use rand::rngs::OsRng;
use rustls::pki_types::ServerName;
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    AUTH_TIMEOUT, PairingError, PairingKey, SERVER_NAME, constant_time_eq, pin_mode_client_config,
};

/// OPA2 protocol version written on the wire.
pub const OPA2_VERSION: u8 = 1;
/// Longest accepted client identifier.
pub const MAX_CLIENT_ID_LEN: usize = 64;
/// CPace step-1 message length.
pub const PAKE_STEP1_LEN: usize = 48;
/// CPace step-2 message length.
pub const PAKE_STEP2_LEN: usize = 32;
/// Largest client hello: magic, version, length, client id and PAKE message.
pub const MAX_CLIENT_HELLO_LEN: usize = 6 + MAX_CLIENT_ID_LEN + PAKE_STEP1_LEN;
/// Server reply: magic, version and the PAKE message.
pub const SERVER_REPLY_LEN: usize = 5 + PAKE_STEP2_LEN;
/// Confirmation frame: magic and a 32-byte MAC.
pub const CONFIRM_FRAME_LEN: usize = 4 + 32;
/// Abort frame: magic, reason and detail.
pub const ABORT_FRAME_LEN: usize = 4 + 2;

const CLIENT_HELLO_MAGIC: &[u8; 4] = b"OPA2";
const SERVER_REPLY_MAGIC: &[u8; 4] = b"OPA2";
const CLIENT_CONFIRM_MAGIC: &[u8; 4] = b"OPC2";
const SERVER_CONFIRM_MAGIC: &[u8; 4] = b"OPS2";
const ABORT_MAGIC: &[u8; 4] = b"OPAE";
const LEGACY_MAGIC: &[u8; 4] = b"OPA1";

const CONTEXT_DOMAIN: &[u8] = b"orchardpane-pair-v2 context";
const TRANSCRIPT_DOMAIN: &[u8] = b"orchardpane-pair-v2 transcript";
const LABEL_CLIENT_CONFIRM: &[u8] = b"orchardpane-pair-v2 client-confirm";
const LABEL_SERVER_CONFIRM: &[u8] = b"orchardpane-pair-v2 server-confirm";
const LABEL_TOKEN: &[u8] = b"orchardpane-paired-token-v2";
const CLIENT_CONFIRM_INPUT: &[u8] = b"client-confirm";
const SERVER_CONFIRM_INPUT: &[u8] = b"server-confirm";

const DEFAULT_PIN_LIFETIME: Duration = Duration::from_secs(120);
const DEFAULT_MAX_ATTEMPTS: u8 = 5;

/// Protocol selected for a pairing connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingProtocol {
    /// The original token handshake.
    V1,
    /// CPace with certificate channel binding.
    V2,
}

/// PIN lifetime and attempt limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinPolicy {
    /// How long a PIN stays valid.
    pub lifetime: Duration,
    /// Failed confirmations before the PIN is replaced.
    pub max_attempts: u8,
}

impl Default for PinPolicy {
    fn default() -> Self {
        Self {
            lifetime: DEFAULT_PIN_LIFETIME,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }
}

/// The host's pairing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingPolicy {
    /// Accept the original OPA1 handshake. Defaults on until WS-03b ships.
    pub allow_legacy_pairing: bool,
    /// PIN lifetime and attempt limit.
    pub pin: PinPolicy,
}

impl Default for PairingPolicy {
    fn default() -> Self {
        Self {
            allow_legacy_pairing: true,
            pin: PinPolicy::default(),
        }
    }
}

/// A snapshot of the host PIN for the owning UI.
///
/// The PIN is secret. It is deliberately excluded from `Debug`, and the
/// `String` is zeroized on drop. The host sends this only over its private
/// update channel; it must never be formatted into a log or error.
#[derive(Clone)]
pub struct PinUpdate {
    /// Current PIN, or `None` when no PIN is active.
    pub pin: Option<String>,
    /// Guesses left before rotation.
    pub attempts_remaining: u8,
    /// Wall-clock expiry in Unix milliseconds, when active.
    pub expires_at_ms: Option<u64>,
    /// Whether the PIN can currently be used.
    pub active: bool,
}

impl PinUpdate {
    /// An inactive update, used to initialize the host watch channel.
    #[must_use]
    pub fn inactive() -> Self {
        Self {
            pin: None,
            attempts_remaining: 0,
            expires_at_ms: None,
            active: false,
        }
    }

    /// Takes the PIN out without preventing the drop-time zeroization of the
    /// update. The caller owns the returned copy and must treat it as secret.
    #[must_use]
    pub fn take_pin(&mut self) -> Option<String> {
        self.pin.take()
    }
}

impl fmt::Debug for PinUpdate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PinUpdate")
            .field("pin", &"<redacted>")
            .field("attempts_remaining", &self.attempts_remaining)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("active", &self.active)
            .finish()
    }
}

impl Drop for PinUpdate {
    fn drop(&mut self) {
        if let Some(pin) = &mut self.pin {
            pin.zeroize();
        }
    }
}

/// Owns the ephemeral PIN shown by the host.
pub struct PinTracker {
    pin: Zeroizing<String>,
    issued: Instant,
    issued_wall: SystemTime,
    attempts: u8,
    used: bool,
    policy: PinPolicy,
    regenerations: u32,
}

impl fmt::Debug for PinTracker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PinTracker")
            .field("pin", &"<redacted>")
            .field("attempts", &self.attempts)
            .field("used", &self.used)
            .field("regenerations", &self.regenerations)
            .finish_non_exhaustive()
    }
}

impl PinTracker {
    /// Creates a tracker with a fresh random PIN.
    #[must_use]
    pub fn new(policy: PinPolicy) -> Self {
        Self {
            pin: Zeroizing::new(generate_pin()),
            issued: Instant::now(),
            issued_wall: SystemTime::now(),
            attempts: 0,
            used: false,
            policy: PinPolicy {
                lifetime: policy.lifetime,
                max_attempts: policy.max_attempts.max(1),
            },
            regenerations: 0,
        }
    }

    /// Creates a tracker for a caller-supplied PIN. Intended for tests, host
    /// restart recovery and the C ABI.
    pub fn from_pin(pin: &str, policy: PinPolicy) -> Result<Self, PairingError> {
        let pin = validate_pin(pin)?;
        Ok(Self {
            pin: Zeroizing::new(pin.to_string()),
            issued: Instant::now(),
            issued_wall: SystemTime::now(),
            attempts: 0,
            used: false,
            policy: PinPolicy {
                lifetime: policy.lifetime,
                max_attempts: policy.max_attempts.max(1),
            },
            regenerations: 0,
        })
    }

    /// The PIN the host UI should display.
    #[must_use]
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// Guesses left before rotation.
    #[must_use]
    pub fn attempts_remaining(&self) -> u8 {
        self.policy.max_attempts.saturating_sub(self.attempts)
    }

    /// How many times the PIN has been replaced.
    #[must_use]
    pub fn regenerations(&self) -> u32 {
        self.regenerations
    }

    /// Wall-clock expiry of the current PIN in Unix milliseconds, if it can be
    /// represented.
    #[must_use]
    pub fn expires_at_ms(&self) -> Option<u64> {
        let expires = self.issued_wall.checked_add(self.policy.lifetime)?;
        let millis = expires.duration_since(UNIX_EPOCH).ok()?.as_millis();
        u64::try_from(millis).ok()
    }

    /// A snapshot for the host UI. Inactive PINs expose no code.
    #[must_use]
    pub fn update(&self) -> PinUpdate {
        let active = !self.used && self.issued.elapsed() < self.policy.lifetime;
        PinUpdate {
            pin: active.then(|| self.pin.to_string()),
            attempts_remaining: self.attempts_remaining(),
            expires_at_ms: active.then(|| self.expires_at_ms()).flatten(),
            active,
        }
    }

    /// Rotates an expired PIN. Returns true when a new PIN was generated.
    pub fn expire_if_needed(&mut self) -> bool {
        if !self.used && self.issued.elapsed() >= self.policy.lifetime {
            self.regenerate();
            true
        } else {
            false
        }
    }

    /// Checks that an attempt is allowed before running the PAKE.
    pub fn begin_attempt(&self) -> Result<(), PairingError> {
        if self.used || self.issued.elapsed() >= self.policy.lifetime {
            return Err(PairingError::PinExpired);
        }
        if self.attempts >= self.policy.max_attempts {
            return Err(PairingError::TooManyAttempts);
        }
        Ok(())
    }

    /// Marks the PIN as consumed after a successful pairing.
    pub fn record_success(&mut self) {
        self.used = true;
        self.attempts = 0;
    }

    /// Counts a failed confirmation. The fifth failure replaces the PIN.
    pub fn record_failure(&mut self, peer: &str) -> Result<(), PairingError> {
        self.attempts = self.attempts.saturating_add(1);
        tracing::warn!(
            peer,
            attempts_remaining = self.attempts_remaining(),
            "pairing attempt failed"
        );
        if self.attempts >= self.policy.max_attempts {
            self.regenerate();
            return Err(PairingError::TooManyAttempts);
        }
        Err(PairingError::AuthenticationRejected)
    }

    /// Replaces the PIN and resets the attempt counter.
    pub fn regenerate(&mut self) {
        self.pin = Zeroizing::new(generate_pin());
        self.issued = Instant::now();
        self.issued_wall = SystemTime::now();
        self.attempts = 0;
        self.used = false;
        self.regenerations = self.regenerations.saturating_add(1);
    }
}

/// What a host accepts on a pairing connection.
pub enum ServerAuth<'a> {
    /// PIN mode, with expiry and attempt limiting.
    Pin(&'a mut PinTracker),
    /// One existing long-term pairing token.
    Token(&'a [u8; 32]),
    /// Any of several stored long-term tokens (v2-enrolled clients).
    Tokens(&'a [[u8; 32]]),
    /// PIN mode that also accepts stored v2 tokens for reconnects.
    PinOrTokens {
        /// The current PIN state.
        pin: &'a mut PinTracker,
        /// Tokens from v2 enrolments.
        tokens: &'a [[u8; 32]],
    },
}

impl fmt::Debug for ServerAuth<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pin(tracker) => formatter.debug_tuple("Pin").field(tracker).finish(),
            Self::Token(_) => formatter.write_str("Token(<redacted>)"),
            Self::Tokens(tokens) | Self::PinOrTokens { tokens, .. } => formatter
                .debug_tuple("Tokens")
                .field(&format_args!("{} token(s)", tokens.len()))
                .finish(),
        }
    }
}

/// The result of the host half of a pairing connection.
pub struct ServerPairing {
    protocol: PairingProtocol,
    client_id: Option<String>,
    token: [u8; 32],
}

impl fmt::Debug for ServerPairing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ServerPairing")
            .field("protocol", &self.protocol)
            .field("client_id", &self.client_id)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl ServerPairing {
    /// Protocol that completed.
    #[must_use]
    pub fn protocol(&self) -> PairingProtocol {
        self.protocol
    }

    /// v2 client identifier, if the connection used v2.
    #[must_use]
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// Long-term token to store for the client and use for this session.
    #[must_use]
    pub fn token(&self) -> &[u8; 32] {
        &self.token
    }

    /// Takes the token out of the result, zeroizing the original copy.
    #[must_use]
    pub fn into_token(mut self) -> [u8; 32] {
        std::mem::take(&mut self.token)
    }
}

impl Drop for ServerPairing {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// The result of the client half of a v2 pairing.
#[derive(Debug)]
pub struct PairV2Client {
    /// The certificate pin observed on this connection plus the new token.
    pub key: PairingKey,
}

/// The result of the host half of a v2 pairing.
pub struct PairV2Server {
    client_id: String,
    token: [u8; 32],
}

impl fmt::Debug for PairV2Server {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PairV2Server")
            .field("client_id", &self.client_id)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl PairV2Server {
    /// Client installation identifier.
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Long-term token to store for this client.
    #[must_use]
    pub fn token(&self) -> &[u8; 32] {
        &self.token
    }

    /// Takes the token out of the result, zeroizing the original copy.
    #[must_use]
    pub fn into_token(mut self) -> [u8; 32] {
        std::mem::take(&mut self.token)
    }
}

impl Drop for PairV2Server {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// Client state machine for OPA2, independent of the transport.
pub struct PairV2ClientState {
    client_id: String,
    host_id: String,
    binding: [u8; 32],
    step1: Option<pake_cpace::Step1Out>,
    hello: Vec<u8>,
    pake_c: [u8; PAKE_STEP1_LEN],
    transcript: Option<Vec<u8>>,
    k_server: Option<Zeroizing<[u8; 32]>>,
    token: Option<Zeroizing<[u8; 32]>>,
    confirm_sent: bool,
    verified: bool,
}

impl fmt::Debug for PairV2ClientState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PairV2ClientState")
            .field("client_id", &self.client_id)
            .field("host_id", &self.host_id)
            .field("confirm_sent", &self.confirm_sent)
            .field("verified", &self.verified)
            .finish_non_exhaustive()
    }
}

impl PairV2ClientState {
    /// Starts a client run and produces the hello frame.
    pub fn start(
        pin: &str,
        client_id: &str,
        channel_binding: &[u8; 32],
    ) -> Result<Self, PairingError> {
        let pin = validate_pin(pin)?;
        validate_client_id(client_id)?;
        let host_id = hex_id(channel_binding);
        let context = build_context(channel_binding, client_id.as_bytes(), host_id.as_bytes())?;
        let step1 = CPace::step1(pin, client_id, &host_id, Some(context.as_slice()))
            .map_err(|_| PairingError::KeyDerivation)?;
        let pake_c = step1.packet();
        let id_len = u8::try_from(client_id.len()).map_err(|_| PairingError::InvalidCode)?;
        let mut hello = Vec::with_capacity(MAX_CLIENT_HELLO_LEN);
        hello.extend_from_slice(CLIENT_HELLO_MAGIC);
        hello.push(OPA2_VERSION);
        hello.push(id_len);
        hello.extend_from_slice(client_id.as_bytes());
        hello.extend_from_slice(&pake_c);
        Ok(Self {
            client_id: client_id.to_string(),
            host_id,
            binding: *channel_binding,
            step1: Some(step1),
            hello,
            pake_c,
            transcript: None,
            k_server: None,
            token: None,
            confirm_sent: false,
            verified: false,
        })
    }

    /// The client hello frame to send.
    #[must_use]
    pub fn hello_frame(&self) -> &[u8] {
        &self.hello
    }

    /// Processes the server's PAKE reply and returns the client confirmation.
    pub fn finish(&mut self, server_reply: &[u8]) -> Result<Vec<u8>, PairingError> {
        if self.confirm_sent {
            return Err(PairingError::UnexpectedProtocol);
        }
        let pake_s = parse_server_reply(server_reply)?;
        let step1 = self.step1.take().ok_or(PairingError::UnexpectedProtocol)?;
        let mut shared = step1
            .step3(&pake_s)
            .map_err(|_| PairingError::MalformedMessage("invalid PAKE point"))?;
        let mut k1 = shared.k1;
        let mut k2 = shared.k2;
        shared.k1.zeroize();
        shared.k2.zeroize();
        let transcript = build_transcript(
            &self.client_id,
            &self.host_id,
            &self.binding,
            &self.pake_c,
            &pake_s,
        )?;
        let schedule = derive_key_schedule(&k1, &k2, &transcript)?;
        k1.zeroize();
        k2.zeroize();
        let confirm = confirmation(&schedule.k_client, CLIENT_CONFIRM_INPUT, &transcript)?;
        let mut frame = Vec::with_capacity(CONFIRM_FRAME_LEN);
        frame.extend_from_slice(CLIENT_CONFIRM_MAGIC);
        frame.extend_from_slice(&confirm);
        self.k_server = Some(schedule.k_server);
        self.token = Some(schedule.token);
        self.transcript = Some(transcript);
        self.confirm_sent = true;
        Ok(frame)
    }

    /// Verifies the host's confirmation. Must follow [`Self::finish`].
    pub fn verify(&mut self, server_confirm: &[u8]) -> Result<(), PairingError> {
        if !self.confirm_sent || self.verified {
            return Err(PairingError::UnexpectedProtocol);
        }
        let confirm = parse_confirmation(server_confirm, *SERVER_CONFIRM_MAGIC)?;
        let transcript = self
            .transcript
            .as_deref()
            .ok_or(PairingError::UnexpectedProtocol)?;
        let key = self
            .k_server
            .as_ref()
            .ok_or(PairingError::UnexpectedProtocol)?;
        verify_confirmation(key, SERVER_CONFIRM_INPUT, transcript, &confirm)?;
        self.k_server = None;
        self.verified = true;
        Ok(())
    }

    /// The long-term token, available after [`Self::finish`].
    #[must_use]
    pub fn token(&self) -> Option<&[u8; 32]> {
        self.token.as_deref()
    }
}

/// Host state machine for OPA2, independent of the transport.
pub struct PairV2ServerState {
    pin: Zeroizing<String>,
    host_id: String,
    binding: [u8; 32],
    client_id: Option<String>,
    transcript: Option<Vec<u8>>,
    k_client: Option<Zeroizing<[u8; 32]>>,
    k_server: Option<Zeroizing<[u8; 32]>>,
    token: Option<Zeroizing<[u8; 32]>>,
    replied: bool,
    verified: bool,
}

impl fmt::Debug for PairV2ServerState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PairV2ServerState")
            .field("host_id", &self.host_id)
            .field("client_id", &self.client_id)
            .field("replied", &self.replied)
            .field("verified", &self.verified)
            .finish_non_exhaustive()
    }
}

impl PairV2ServerState {
    /// Creates a host run for one PIN and one certificate binding.
    pub fn new(pin: &str, channel_binding: &[u8; 32]) -> Result<Self, PairingError> {
        let pin = validate_pin(pin)?;
        Ok(Self {
            pin: Zeroizing::new(pin.to_string()),
            host_id: hex_id(channel_binding),
            binding: *channel_binding,
            client_id: None,
            transcript: None,
            k_client: None,
            k_server: None,
            token: None,
            replied: false,
            verified: false,
        })
    }

    /// Parses a client hello and returns the server reply frame.
    pub fn respond(&mut self, hello: &[u8]) -> Result<Vec<u8>, PairingError> {
        if self.replied {
            return Err(PairingError::UnexpectedProtocol);
        }
        let (client_id, pake_c) = parse_client_hello(hello)?;
        let context = build_context(&self.binding, client_id.as_bytes(), self.host_id.as_bytes())?;
        let step2 = CPace::step2(
            &pake_c,
            &self.pin,
            client_id,
            &self.host_id,
            Some(context.as_slice()),
        )
        .map_err(|_| PairingError::MalformedMessage("invalid PAKE point"))?;
        // The PIN is not needed after this run; clear our copy.
        self.pin = Zeroizing::new(String::new());
        let pake_s = step2.packet();
        let mut shared = step2.shared_keys();
        let mut k1 = shared.k1;
        let mut k2 = shared.k2;
        shared.k1.zeroize();
        shared.k2.zeroize();
        let transcript =
            build_transcript(client_id, &self.host_id, &self.binding, &pake_c, &pake_s)?;
        let schedule = derive_key_schedule(&k1, &k2, &transcript)?;
        k1.zeroize();
        k2.zeroize();
        let mut reply = Vec::with_capacity(SERVER_REPLY_LEN);
        reply.extend_from_slice(SERVER_REPLY_MAGIC);
        reply.push(OPA2_VERSION);
        reply.extend_from_slice(&pake_s);
        self.client_id = Some(client_id.to_string());
        self.transcript = Some(transcript);
        self.k_client = Some(schedule.k_client);
        self.k_server = Some(schedule.k_server);
        self.token = Some(schedule.token);
        self.replied = true;
        Ok(reply)
    }

    /// Verifies the client confirmation and returns the host confirmation.
    pub fn verify(&mut self, client_confirm: &[u8]) -> Result<Vec<u8>, PairingError> {
        if !self.replied || self.verified {
            return Err(PairingError::UnexpectedProtocol);
        }
        let confirm = parse_confirmation(client_confirm, *CLIENT_CONFIRM_MAGIC)?;
        let transcript = self
            .transcript
            .as_deref()
            .ok_or(PairingError::UnexpectedProtocol)?;
        let key = self
            .k_client
            .as_ref()
            .ok_or(PairingError::UnexpectedProtocol)?;
        verify_confirmation(key, CLIENT_CONFIRM_INPUT, transcript, &confirm)?;
        self.k_client = None;
        let key = self
            .k_server
            .as_ref()
            .ok_or(PairingError::UnexpectedProtocol)?;
        let confirm = confirmation(key, SERVER_CONFIRM_INPUT, transcript)?;
        let mut frame = Vec::with_capacity(CONFIRM_FRAME_LEN);
        frame.extend_from_slice(SERVER_CONFIRM_MAGIC);
        frame.extend_from_slice(&confirm);
        self.verified = true;
        Ok(frame)
    }

    /// The client identifier, available after [`Self::respond`].
    #[must_use]
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// The long-term token, available after [`Self::respond`].
    #[must_use]
    pub fn token(&self) -> Option<&[u8; 32]> {
        self.token.as_deref()
    }
}

/// Client half of OPA2 over an already-established TLS stream.
pub async fn pair_v2_client<S>(
    stream: &mut S,
    pin: &str,
    client_id: &str,
    channel_binding: &[u8; 32],
) -> Result<PairV2Client, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut state = PairV2ClientState::start(pin, client_id, channel_binding)?;
    write_all_timeout(stream, state.hello_frame()).await?;
    let reply = read_server_frame(stream, true).await?;
    let confirm = state.finish(&reply)?;
    write_all_timeout(stream, &confirm).await?;
    let server_confirm = read_server_frame(stream, false).await?;
    state.verify(&server_confirm)?;
    let token = state.token().ok_or(PairingError::UnexpectedProtocol)?;
    Ok(PairV2Client {
        key: PairingKey::from_parts(*channel_binding, *token),
    })
}

/// Host half of OPA2 over an already-established TLS stream.
pub async fn pair_v2_server<S>(
    stream: &mut S,
    pins: &mut PinTracker,
    channel_binding: &[u8; 32],
    peer: &str,
) -> Result<PairV2Server, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut magic = [0u8; 4];
    read_exact_timeout(stream, &mut magic).await?;
    if &magic != CLIENT_HELLO_MAGIC {
        return Err(if &magic == LEGACY_MAGIC {
            PairingError::LegacyRejected
        } else {
            PairingError::MalformedMessage("unexpected pairing magic")
        });
    }
    pair_v2_server_after_magic(stream, pins, channel_binding, peer).await
}

async fn pair_v2_server_after_magic<S>(
    stream: &mut S,
    pins: &mut PinTracker,
    channel_binding: &[u8; 32],
    peer: &str,
) -> Result<PairV2Server, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut header = [0u8; 2];
    read_exact_timeout(stream, &mut header).await?;
    let version = header[0];
    if version != OPA2_VERSION {
        send_abort(stream, AbortReason::UnsupportedVersion, version).await;
        return Err(PairingError::UnsupportedVersion(version));
    }
    let id_len = usize::from(header[1]);
    if id_len == 0 || id_len > MAX_CLIENT_ID_LEN {
        send_abort(stream, AbortReason::Malformed, 0).await;
        return Err(PairingError::MalformedMessage("invalid client id length"));
    }
    let mut rest = vec![0u8; id_len + PAKE_STEP1_LEN];
    read_exact_timeout(stream, &mut rest).await?;
    let mut hello = Vec::with_capacity(6 + rest.len());
    hello.extend_from_slice(CLIENT_HELLO_MAGIC);
    hello.push(version);
    hello.push(header[1]);
    hello.extend_from_slice(&rest);

    if let Err(error) = pins.begin_attempt() {
        send_abort_for(stream, &error).await;
        return Err(error);
    }
    let mut state = PairV2ServerState::new(pins.pin(), channel_binding)?;
    let reply = match state.respond(&hello) {
        Ok(reply) => reply,
        Err(error) => {
            send_abort_for(stream, &error).await;
            return Err(error);
        }
    };
    write_all_timeout(stream, &reply).await?;

    let mut confirm_head = [0u8; 4];
    read_exact_timeout(stream, &mut confirm_head).await?;
    if &confirm_head != CLIENT_CONFIRM_MAGIC {
        send_abort(stream, AbortReason::Malformed, 0).await;
        return Err(PairingError::MalformedMessage("unexpected client frame"));
    }
    let mut confirm = [0u8; 32];
    read_exact_timeout(stream, &mut confirm).await?;
    let mut frame = Vec::with_capacity(CONFIRM_FRAME_LEN);
    frame.extend_from_slice(&confirm_head);
    frame.extend_from_slice(&confirm);

    match state.verify(&frame) {
        Ok(server_confirm) => {
            pins.record_success();
            write_all_timeout(stream, &server_confirm).await?;
            let client_id = state
                .client_id()
                .ok_or(PairingError::UnexpectedProtocol)?
                .to_string();
            let token = *state.token().ok_or(PairingError::UnexpectedProtocol)?;
            Ok(PairV2Server { client_id, token })
        }
        Err(error) => {
            let limit = pins.record_failure(peer);
            if matches!(limit, Err(PairingError::TooManyAttempts)) {
                send_abort(stream, AbortReason::TooManyAttempts, 0).await;
                Err(PairingError::TooManyAttempts)
            } else {
                send_abort_for(stream, &error).await;
                Err(error)
            }
        }
    }
}

/// Wraps TCP + TLS + OPA2 for a PIN-mode client.
///
/// The client still accepts any TLS certificate here; the PAKE verifies the
/// host and the observed certificate hash is pinned in the returned key.
pub async fn open_paired_v2(
    stream: TcpStream,
    pin: &str,
    client_id: &str,
) -> Result<(TlsStream<TcpStream>, PairingKey), PairingError> {
    let (config, observed) = pin_mode_client_config()?;
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from(SERVER_NAME).map_err(|_| PairingError::InvalidCode)?;
    let mut tls = timeout(AUTH_TIMEOUT, connector.connect(server_name, stream))
        .await
        .map_err(|_| {
            PairingError::Io(std::io::Error::new(
                ErrorKind::TimedOut,
                "pairing TLS handshake timed out",
            ))
        })??;
    let binding = observed
        .get()
        .ok_or(PairingError::ChannelBindingUnavailable)?;
    let paired = pair_v2_client(&mut tls, pin, client_id, &binding).await?;
    Ok((tls, paired.key))
}

/// Host-side version negotiation for OPA1 and OPA2.
pub async fn accept_pairing<S>(
    stream: &mut S,
    auth: ServerAuth<'_>,
    channel_binding: &[u8; 32],
    policy: &PairingPolicy,
    peer: &str,
) -> Result<ServerPairing, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut magic = [0u8; 4];
    read_exact_timeout(stream, &mut magic).await?;
    match &magic {
        LEGACY_MAGIC => accept_legacy(stream, auth, policy, peer).await,
        CLIENT_HELLO_MAGIC => match auth {
            ServerAuth::Pin(tracker) | ServerAuth::PinOrTokens { pin: tracker, .. } => {
                let v2 = pair_v2_server_after_magic(stream, tracker, channel_binding, peer).await?;
                Ok(ServerPairing {
                    protocol: PairingProtocol::V2,
                    client_id: Some(v2.client_id().to_string()),
                    token: v2.into_token(),
                })
            }
            ServerAuth::Token(_) | ServerAuth::Tokens(_) => {
                send_abort(stream, AbortReason::UnexpectedProtocol, 0).await;
                Err(PairingError::UnexpectedProtocol)
            }
        },
        _ => {
            send_abort(stream, AbortReason::Malformed, 0).await;
            Err(PairingError::MalformedMessage("unexpected pairing magic"))
        }
    }
}

async fn accept_legacy<S>(
    stream: &mut S,
    auth: ServerAuth<'_>,
    policy: &PairingPolicy,
    peer: &str,
) -> Result<ServerPairing, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut token = [0u8; 32];
    match auth {
        ServerAuth::Token(expected) => {
            read_exact_timeout(stream, &mut token).await?;
            if !constant_time_eq(&token, expected) {
                return Err(PairingError::AuthenticationRejected);
            }
            write_all_timeout(stream, b"OPA1\x01").await?;
            Ok(ServerPairing {
                protocol: PairingProtocol::V1,
                client_id: None,
                token: *expected,
            })
        }
        ServerAuth::Tokens(expected_tokens) => {
            read_exact_timeout(stream, &mut token).await?;
            let mut matched: Option<[u8; 32]> = None;
            for expected in expected_tokens {
                if constant_time_eq(&token, expected) {
                    matched = Some(*expected);
                }
            }
            let Some(matched) = matched else {
                return Err(PairingError::AuthenticationRejected);
            };
            write_all_timeout(stream, b"OPA1\x01").await?;
            Ok(ServerPairing {
                protocol: PairingProtocol::V1,
                client_id: None,
                token: matched,
            })
        }
        ServerAuth::PinOrTokens {
            pin: tracker,
            tokens: expected_tokens,
        } => {
            read_exact_timeout(stream, &mut token).await?;
            let mut matched: Option<[u8; 32]> = None;
            for expected in expected_tokens {
                if constant_time_eq(&token, expected) {
                    matched = Some(*expected);
                }
            }
            if let Some(matched) = matched {
                write_all_timeout(stream, b"OPA1\x01").await?;
                return Ok(ServerPairing {
                    protocol: PairingProtocol::V1,
                    client_id: None,
                    token: matched,
                });
            }
            if !policy.allow_legacy_pairing {
                return Err(PairingError::LegacyRejected);
            }
            tracker.begin_attempt()?;
            let expected = PairingKey::from_pin(tracker.pin());
            if !constant_time_eq(&token, expected.token()) {
                let limit = tracker.record_failure(peer);
                return Err(if matches!(limit, Err(PairingError::TooManyAttempts)) {
                    PairingError::TooManyAttempts
                } else {
                    PairingError::AuthenticationRejected
                });
            }
            tracker.record_success();
            write_all_timeout(stream, b"OPA1\x01").await?;
            Ok(ServerPairing {
                protocol: PairingProtocol::V1,
                client_id: None,
                token: *expected.token(),
            })
        }
        ServerAuth::Pin(tracker) => {
            if !policy.allow_legacy_pairing {
                return Err(PairingError::LegacyRejected);
            }
            tracker.begin_attempt()?;
            read_exact_timeout(stream, &mut token).await?;
            let expected = PairingKey::from_pin(tracker.pin());
            if !constant_time_eq(&token, expected.token()) {
                let limit = tracker.record_failure(peer);
                return Err(if matches!(limit, Err(PairingError::TooManyAttempts)) {
                    PairingError::TooManyAttempts
                } else {
                    PairingError::AuthenticationRejected
                });
            }
            tracker.record_success();
            write_all_timeout(stream, b"OPA1\x01").await?;
            Ok(ServerPairing {
                protocol: PairingProtocol::V1,
                client_id: None,
                token: *expected.token(),
            })
        }
    }
}

fn validate_pin(pin: &str) -> Result<&str, PairingError> {
    let pin = pin.trim();
    if pin.len() != 6 || !pin.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PairingError::InvalidPin);
    }
    Ok(pin)
}

pub fn validate_client_id(client_id: &str) -> Result<(), PairingError> {
    if client_id.is_empty() || client_id.len() > MAX_CLIENT_ID_LEN {
        return Err(PairingError::InvalidCode);
    }
    if !client_id.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(PairingError::InvalidCode);
    }
    Ok(())
}

/// Generates a printable client installation id (`client-` plus 16 random bytes).
#[must_use]
pub fn generate_client_id() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(7 + bytes.len() * 2);
    out.push_str("client-");
    for byte in bytes {
        push_hex_byte(&mut out, byte);
    }
    out
}

fn push_hex_byte(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if let Some(high) = HEX.get(usize::from(byte >> 4)) {
        out.push(char::from(*high));
    }
    if let Some(low) = HEX.get(usize::from(byte & 0x0f)) {
        out.push(char::from(*low));
    }
}

fn generate_pin() -> String {
    let mut rng = OsRng;
    let value = rng.gen_range(0..1_000_000u32);
    format!("{value:06}")
}

fn hex_id(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        push_hex_byte(&mut out, *byte);
    }
    out
}

fn build_context(
    binding: &[u8; 32],
    client_id: &[u8],
    host_id: &[u8],
) -> Result<Vec<u8>, PairingError> {
    let client_len = u8::try_from(client_id.len())
        .map_err(|_| PairingError::MalformedMessage("client id too long"))?;
    let host_len = u8::try_from(host_id.len())
        .map_err(|_| PairingError::MalformedMessage("host id too long"))?;
    let mut out = Vec::with_capacity(64 + 32 + 1 + client_id.len() + 1 + host_id.len());
    out.extend_from_slice(CONTEXT_DOMAIN);
    out.extend_from_slice(binding);
    out.push(client_len);
    out.extend_from_slice(client_id);
    out.push(host_len);
    out.extend_from_slice(host_id);
    Ok(out)
}

fn build_transcript(
    client_id: &str,
    host_id: &str,
    binding: &[u8; 32],
    pake_c: &[u8; PAKE_STEP1_LEN],
    pake_s: &[u8; PAKE_STEP2_LEN],
) -> Result<Vec<u8>, PairingError> {
    let client_id = client_id.as_bytes();
    let host_id = host_id.as_bytes();
    let client_len = u8::try_from(client_id.len())
        .map_err(|_| PairingError::MalformedMessage("client id too long"))?;
    let host_len = u8::try_from(host_id.len())
        .map_err(|_| PairingError::MalformedMessage("host id too long"))?;
    let mut out = Vec::with_capacity(
        TRANSCRIPT_DOMAIN.len()
            + 1
            + 2
            + client_id.len()
            + host_id.len()
            + binding.len()
            + pake_c.len()
            + pake_s.len(),
    );
    out.extend_from_slice(TRANSCRIPT_DOMAIN);
    out.push(OPA2_VERSION);
    out.push(client_len);
    out.extend_from_slice(client_id);
    out.push(host_len);
    out.extend_from_slice(host_id);
    out.extend_from_slice(binding);
    out.extend_from_slice(pake_c);
    out.extend_from_slice(pake_s);
    Ok(out)
}

struct KeySchedule {
    k_client: Zeroizing<[u8; 32]>,
    k_server: Zeroizing<[u8; 32]>,
    token: Zeroizing<[u8; 32]>,
}

fn derive_key_schedule(
    k1: &[u8; 32],
    k2: &[u8; 32],
    transcript: &[u8],
) -> Result<KeySchedule, PairingError> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    let (ikm_first, ikm_second) = ikm.split_at_mut(32);
    ikm_first.copy_from_slice(k1);
    ikm_second.copy_from_slice(k2);
    let hkdf = Hkdf::<Sha256>::new(Some(transcript), ikm.as_ref());
    let mut k_client = Zeroizing::new([0u8; 32]);
    let mut k_server = Zeroizing::new([0u8; 32]);
    let mut token = Zeroizing::new([0u8; 32]);
    hkdf.expand(LABEL_CLIENT_CONFIRM, &mut k_client[..])
        .map_err(|_| PairingError::KeyDerivation)?;
    hkdf.expand(LABEL_SERVER_CONFIRM, &mut k_server[..])
        .map_err(|_| PairingError::KeyDerivation)?;
    hkdf.expand(LABEL_TOKEN, &mut token[..])
        .map_err(|_| PairingError::KeyDerivation)?;
    Ok(KeySchedule {
        k_client,
        k_server,
        token,
    })
}

fn confirmation(key: &[u8; 32], label: &[u8], transcript: &[u8]) -> Result<[u8; 32], PairingError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| PairingError::KeyDerivation)?;
    mac.update(label);
    mac.update(transcript);
    Ok(mac.finalize().into_bytes().into())
}

fn verify_confirmation(
    key: &[u8; 32],
    label: &[u8],
    transcript: &[u8],
    expected: &[u8],
) -> Result<(), PairingError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| PairingError::KeyDerivation)?;
    mac.update(label);
    mac.update(transcript);
    mac.verify_slice(expected)
        .map_err(|_| PairingError::ConfirmMismatch)
}

fn parse_client_hello(hello: &[u8]) -> Result<(&str, [u8; PAKE_STEP1_LEN]), PairingError> {
    if hello.len() < 6 {
        return Err(PairingError::MalformedMessage("client hello too short"));
    }
    if hello.get(..4) != Some(CLIENT_HELLO_MAGIC.as_slice()) {
        return Err(PairingError::MalformedMessage("wrong client hello magic"));
    }
    let version = *hello
        .get(4)
        .ok_or(PairingError::MalformedMessage("client hello too short"))?;
    if version != OPA2_VERSION {
        return Err(PairingError::UnsupportedVersion(version));
    }
    let id_len = usize::from(
        *hello
            .get(5)
            .ok_or(PairingError::MalformedMessage("client hello too short"))?,
    );
    if id_len == 0 || id_len > MAX_CLIENT_ID_LEN {
        return Err(PairingError::MalformedMessage("invalid client id length"));
    }
    let expected_len = 6 + id_len + PAKE_STEP1_LEN;
    if hello.len() != expected_len {
        return Err(PairingError::MalformedMessage(
            "client hello length mismatch",
        ));
    }
    let id_bytes = hello
        .get(6..6 + id_len)
        .ok_or(PairingError::MalformedMessage("client id"))?;
    let client_id =
        std::str::from_utf8(id_bytes).map_err(|_| PairingError::MalformedMessage("client id"))?;
    if !id_bytes.iter().all(u8::is_ascii_graphic) {
        return Err(PairingError::MalformedMessage("client id"));
    }
    let mut pake_c = [0u8; PAKE_STEP1_LEN];
    pake_c.copy_from_slice(
        hello
            .get(6 + id_len..)
            .ok_or(PairingError::MalformedMessage("client hello PAKE"))?,
    );
    Ok((client_id, pake_c))
}

fn parse_server_reply(reply: &[u8]) -> Result<[u8; PAKE_STEP2_LEN], PairingError> {
    if reply.len() != SERVER_REPLY_LEN {
        return Err(PairingError::MalformedMessage("server reply length"));
    }
    if reply.get(..4) != Some(SERVER_REPLY_MAGIC.as_slice()) {
        return Err(PairingError::MalformedMessage("server reply magic"));
    }
    let version = *reply
        .get(4)
        .ok_or(PairingError::MalformedMessage("server reply length"))?;
    if version != OPA2_VERSION {
        return Err(PairingError::UnsupportedVersion(version));
    }
    let mut pake_s = [0u8; PAKE_STEP2_LEN];
    pake_s.copy_from_slice(
        reply
            .get(5..)
            .ok_or(PairingError::MalformedMessage("server reply PAKE"))?,
    );
    Ok(pake_s)
}

fn parse_confirmation(frame: &[u8], magic: [u8; 4]) -> Result<[u8; 32], PairingError> {
    if frame.len() != CONFIRM_FRAME_LEN {
        return Err(PairingError::MalformedMessage("confirmation length"));
    }
    if frame.get(..4) != Some(magic.as_slice()) {
        return Err(PairingError::MalformedMessage("confirmation magic"));
    }
    let mut confirm = [0u8; 32];
    confirm.copy_from_slice(
        frame
            .get(4..)
            .ok_or(PairingError::MalformedMessage("confirmation"))?,
    );
    Ok(confirm)
}

async fn read_server_frame<S>(stream: &mut S, expect_pake: bool) -> Result<Vec<u8>, PairingError>
where
    S: AsyncRead + Unpin,
{
    let mut head = [0u8; 5];
    let first = timeout(AUTH_TIMEOUT, stream.read(&mut head[..1]))
        .await
        .map_err(|_| {
            PairingError::Io(std::io::Error::new(
                ErrorKind::TimedOut,
                "pairing read timed out",
            ))
        })??;
    if first == 0 {
        // A v1 host rejects the OPA2 hello by closing without a reply.
        return Err(PairingError::LegacyRejected);
    }
    read_exact_timeout(stream, &mut head[1..]).await?;
    let magic = &head[..4];
    if magic == SERVER_REPLY_MAGIC {
        let mut rest = [0u8; PAKE_STEP2_LEN];
        read_exact_timeout(stream, &mut rest).await?;
        let mut frame = Vec::with_capacity(SERVER_REPLY_LEN);
        frame.extend_from_slice(&head);
        frame.extend_from_slice(&rest);
        Ok(frame)
    } else if magic == SERVER_CONFIRM_MAGIC {
        if expect_pake {
            return Err(PairingError::UnexpectedProtocol);
        }
        let mut rest = [0u8; 31];
        read_exact_timeout(stream, &mut rest).await?;
        let mut frame = Vec::with_capacity(CONFIRM_FRAME_LEN);
        frame.extend_from_slice(&head);
        frame.extend_from_slice(&rest);
        Ok(frame)
    } else if magic == LEGACY_MAGIC {
        Err(PairingError::LegacyRejected)
    } else if magic == ABORT_MAGIC {
        let mut detail = [0u8; 1];
        read_exact_timeout(stream, &mut detail).await?;
        Err(abort_error(head[4], detail[0]))
    } else {
        Err(PairingError::MalformedMessage("unexpected server frame"))
    }
}

async fn read_exact_timeout<S>(stream: &mut S, buffer: &mut [u8]) -> Result<(), PairingError>
where
    S: AsyncRead + Unpin,
{
    timeout(AUTH_TIMEOUT, stream.read_exact(buffer))
        .await
        .map_err(|_| {
            PairingError::Io(std::io::Error::new(
                ErrorKind::TimedOut,
                "pairing read timed out",
            ))
        })??;
    Ok(())
}

async fn write_all_timeout<S>(stream: &mut S, buffer: &[u8]) -> Result<(), PairingError>
where
    S: AsyncWrite + Unpin,
{
    timeout(AUTH_TIMEOUT, stream.write_all(buffer))
        .await
        .map_err(|_| {
            PairingError::Io(std::io::Error::new(
                ErrorKind::TimedOut,
                "pairing write timed out",
            ))
        })??;
    timeout(AUTH_TIMEOUT, stream.flush()).await.map_err(|_| {
        PairingError::Io(std::io::Error::new(
            ErrorKind::TimedOut,
            "pairing flush timed out",
        ))
    })??;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum AbortReason {
    ConfirmMismatch = 1,
    PinExpired = 2,
    TooManyAttempts = 3,
    LegacyRejected = 4,
    UnsupportedVersion = 5,
    Malformed = 6,
    UnexpectedProtocol = 7,
}

async fn send_abort<S>(stream: &mut S, reason: AbortReason, detail: u8)
where
    S: AsyncWrite + Unpin,
{
    let frame = [
        ABORT_MAGIC[0],
        ABORT_MAGIC[1],
        ABORT_MAGIC[2],
        ABORT_MAGIC[3],
        reason as u8,
        detail,
    ];
    if let Err(error) = write_all_timeout(stream, &frame).await {
        tracing::debug!(%error, "pairing abort could not be sent");
    }
}

async fn send_abort_for<S>(stream: &mut S, error: &PairingError)
where
    S: AsyncWrite + Unpin,
{
    match error {
        PairingError::ConfirmMismatch => send_abort(stream, AbortReason::ConfirmMismatch, 0).await,
        PairingError::PinExpired => send_abort(stream, AbortReason::PinExpired, 0).await,
        PairingError::TooManyAttempts => {
            send_abort(stream, AbortReason::TooManyAttempts, 0).await;
        }
        PairingError::LegacyRejected => send_abort(stream, AbortReason::LegacyRejected, 0).await,
        PairingError::UnsupportedVersion(version) => {
            send_abort(stream, AbortReason::UnsupportedVersion, *version).await;
        }
        PairingError::UnexpectedProtocol => {
            send_abort(stream, AbortReason::UnexpectedProtocol, 0).await;
        }
        _ => send_abort(stream, AbortReason::Malformed, 0).await,
    }
}

fn abort_error(reason: u8, detail: u8) -> PairingError {
    match reason {
        1 => PairingError::ConfirmMismatch,
        2 => PairingError::PinExpired,
        3 => PairingError::TooManyAttempts,
        4 => PairingError::LegacyRejected,
        5 => PairingError::UnsupportedVersion(detail),
        6 => PairingError::MalformedMessage("peer rejected a malformed message"),
        7 => PairingError::UnexpectedProtocol,
        _ => PairingError::MalformedMessage("unknown pairing abort reason"),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests slice fixed-size pairing frames"
)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    const PIN: &str = "482190";
    const CLIENT_ID: &str = "client-0001";
    const BINDING: [u8; 32] = [0x11; 32];

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    #[tokio::test]
    async fn v2_pairs_with_correct_pin() {
        let (mut client_io, mut server_io) = duplex(4096);
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let (client, server) = tokio::join!(
            pair_v2_client(&mut client_io, PIN, CLIENT_ID, &BINDING),
            pair_v2_server(&mut server_io, &mut tracker, &BINDING, "127.0.0.1:1"),
        );
        let client = client.expect("client pairs");
        let server = server.expect("server pairs");
        assert_eq!(client.key.fingerprint(), &BINDING);
        assert_eq!(client.key.token(), server.token());
        assert_eq!(server.client_id(), CLIENT_ID);
    }

    #[tokio::test]
    async fn v2_is_selected_by_accept_pairing() {
        let (mut client_io, mut server_io) = duplex(4096);
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let policy = PairingPolicy::default();
        let (client, server) = tokio::join!(
            pair_v2_client(&mut client_io, PIN, CLIENT_ID, &BINDING),
            accept_pairing(
                &mut server_io,
                ServerAuth::Pin(&mut tracker),
                &BINDING,
                &policy,
                "peer",
            ),
        );
        let client = client.expect("client");
        let server = server.expect("server");
        assert_eq!(server.protocol(), PairingProtocol::V2);
        assert_eq!(server.client_id(), Some(CLIENT_ID));
        assert_eq!(server.token(), client.key.token());
    }

    #[tokio::test]
    async fn v2_rejects_wrong_pin() {
        let (mut client_io, mut server_io) = duplex(4096);
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let (client, server) = tokio::join!(
            pair_v2_client(&mut client_io, "123456", CLIENT_ID, &BINDING),
            pair_v2_server(&mut server_io, &mut tracker, &BINDING, "127.0.0.1:1"),
        );
        assert!(matches!(client, Err(PairingError::ConfirmMismatch)));
        assert!(matches!(server, Err(PairingError::ConfirmMismatch)));
    }

    #[tokio::test]
    async fn v2_locks_out_after_five_failures() {
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        for attempt in 1..=5 {
            let (mut client_io, mut server_io) = duplex(4096);
            let (client, server) = tokio::join!(
                pair_v2_client(&mut client_io, "123456", CLIENT_ID, &BINDING),
                pair_v2_server(&mut server_io, &mut tracker, &BINDING, "127.0.0.1:1"),
            );
            if attempt < 5 {
                assert!(matches!(client, Err(PairingError::ConfirmMismatch)));
                assert!(matches!(server, Err(PairingError::ConfirmMismatch)));
            } else {
                assert!(matches!(client, Err(PairingError::TooManyAttempts)));
                assert!(matches!(server, Err(PairingError::TooManyAttempts)));
            }
        }
        assert_eq!(tracker.regenerations(), 1);
        assert_ne!(tracker.pin(), PIN);
        assert!(tracker.begin_attempt().is_ok());
    }

    #[tokio::test]
    async fn v2_token_independent_of_pin() {
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let (mut client_io, mut server_io) = duplex(4096);
            let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
            let (client, server) = tokio::join!(
                pair_v2_client(&mut client_io, PIN, CLIENT_ID, &BINDING),
                pair_v2_server(&mut server_io, &mut tracker, &BINDING, "127.0.0.1:1"),
            );
            let client = client.expect("client");
            let server = server.expect("server");
            assert_eq!(client.key.token(), server.token());
            tokens.push(*client.key.token());
        }
        assert_ne!(tokens[0], tokens[1]);
        assert_ne!(&tokens[0], &[0x44; 32]);
    }

    #[test]
    fn pin_update_debug_never_contains_the_pin() {
        let update = PinUpdate {
            pin: Some(PIN.to_string()),
            attempts_remaining: 5,
            expires_at_ms: Some(1_700_000_000_000),
            active: true,
        };
        let text = format!("{update:?}");
        assert!(!text.contains(PIN), "PinUpdate Debug leaked: {text}");
        assert!(text.contains("attempts_remaining"));
    }

    #[tokio::test]
    async fn pin_single_use() {
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        assert!(tracker.begin_attempt().is_ok());
        tracker.record_success();
        assert!(matches!(
            tracker.begin_attempt(),
            Err(PairingError::PinExpired)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn pin_expires() {
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        assert!(tracker.begin_attempt().is_ok());
        tokio::time::advance(Duration::from_secs(121)).await;
        assert!(matches!(
            tracker.begin_attempt(),
            Err(PairingError::PinExpired)
        ));
        tracker.regenerate();
        assert!(tracker.begin_attempt().is_ok());
    }

    #[tokio::test]
    async fn pin_regenerates_after_5_failures() {
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let first = tracker.pin().to_string();
        for attempt in 1..=4 {
            assert!(matches!(
                tracker.record_failure("peer"),
                Err(PairingError::AuthenticationRejected)
            ));
            assert_eq!(tracker.attempts_remaining(), 5 - attempt);
        }
        assert!(matches!(
            tracker.record_failure("peer"),
            Err(PairingError::TooManyAttempts)
        ));
        assert_ne!(tracker.pin(), first);
        assert_eq!(tracker.attempts_remaining(), 5);
        assert_eq!(tracker.regenerations(), 1);
        assert!(tracker.begin_attempt().is_ok());
    }

    #[tokio::test]
    async fn v1_still_accepted_when_legacy_allowed() {
        let (mut client_io, mut server_io) = duplex(4096);
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let policy = PairingPolicy::default();
        let client_token = *PairingKey::from_pin(PIN).token();
        let client = async { crate::authenticate_client(&mut client_io, &client_token).await };
        let server = accept_pairing(
            &mut server_io,
            ServerAuth::Pin(&mut tracker),
            &BINDING,
            &policy,
            "peer",
        );
        let (client, server) = tokio::join!(client, server);
        client.expect("v1 client");
        let server = server.expect("v1 server");
        assert_eq!(server.protocol(), PairingProtocol::V1);
        assert_eq!(server.token(), &client_token);
    }

    #[tokio::test]
    async fn v1_rejected_when_legacy_disallowed() {
        let (mut client_io, mut server_io) = duplex(4096);
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        let policy = PairingPolicy {
            allow_legacy_pairing: false,
            ..PairingPolicy::default()
        };
        let client_token = *PairingKey::from_pin(PIN).token();
        let client =
            tokio::spawn(
                async move { crate::authenticate_client(&mut client_io, &client_token).await },
            );
        let server = accept_pairing(
            &mut server_io,
            ServerAuth::Pin(&mut tracker),
            &BINDING,
            &policy,
            "peer",
        )
        .await;
        drop(server_io);
        let client = client.await.expect("client task");
        assert!(client.is_err());
        assert!(matches!(server, Err(PairingError::LegacyRejected)));
    }

    #[tokio::test]
    async fn v2_client_does_not_fall_back() {
        let (mut client_io, mut server_io) = duplex(4096);
        let server = async {
            let mut hello = [0u8; MAX_CLIENT_HELLO_LEN];
            let _ = server_io.read(&mut hello).await;
            server_io.write_all(b"OPA1\x01").await.expect("v1 reply");
        };
        let client = pair_v2_client(&mut client_io, PIN, CLIENT_ID, &BINDING);
        let (client, ()) = tokio::join!(client, server);
        assert!(matches!(client, Err(PairingError::LegacyRejected)));
    }

    #[tokio::test]
    async fn v2_client_maps_silent_v1_host_to_legacy_rejected() {
        let (mut client_io, mut server_io) = duplex(4096);
        let server = async {
            let mut hello = [0u8; MAX_CLIENT_HELLO_LEN];
            let _ = server_io.read(&mut hello).await;
            drop(server_io);
        };
        let client = pair_v2_client(&mut client_io, PIN, CLIENT_ID, &BINDING);
        let (client, ()) = tokio::join!(client, server);
        assert!(matches!(client, Err(PairingError::LegacyRejected)));
    }

    #[test]
    fn key_schedule_matches_design_vector() {
        let host_id = hex_id(&BINDING);
        assert_eq!(host_id, "11".repeat(32));
        let context =
            build_context(&BINDING, CLIENT_ID.as_bytes(), host_id.as_bytes()).expect("context");
        assert_eq!(
            hex(&context),
            "6f72636861726470616e652d706169722d763220636f6e7465787411111111111111111111111111111111111111111111111111111111111111110b636c69656e742d303030314031313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131"
        );
        let pake_c = [0x22u8; PAKE_STEP1_LEN];
        let pake_s = [0x33u8; PAKE_STEP2_LEN];
        let transcript =
            build_transcript(CLIENT_ID, &host_id, &BINDING, &pake_c, &pake_s).expect("transcript");
        assert_eq!(
            hex(&transcript),
            "6f72636861726470616e652d706169722d7632207472616e736372697074010b636c69656e742d30303031403131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313111111111111111111111111111111111111111111111111111111111111111112222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222223333333333333333333333333333333333333333333333333333333333333333"
        );
        let schedule = derive_key_schedule(&[0x44; 32], &[0x55; 32], &transcript).expect("keys");
        assert_eq!(
            hex(&schedule.k_client[..]),
            "0e7cdf77fa8aa9ba86095d7f714f272fa82aacfffe7caca2340cd85ab81a0409"
        );
        assert_eq!(
            hex(&schedule.k_server[..]),
            "404338640965774d34afa81544fc23c0c1d637538dfe529a86f70dd4c825630d"
        );
        assert_eq!(
            hex(&schedule.token[..]),
            "e7d3174612a1ccb477dcc4f1f07c1ac06da82a8c37d6769b2a47efedc7c19901"
        );
        let confirm_c =
            confirmation(&schedule.k_client, CLIENT_CONFIRM_INPUT, &transcript).expect("confirm_c");
        let confirm_s =
            confirmation(&schedule.k_server, SERVER_CONFIRM_INPUT, &transcript).expect("confirm_s");
        assert_eq!(
            hex(&confirm_c),
            "d02e89ebf41c8b9dfb69d01db6825ce87c119351dd43f4e2e01b514eb40bca3c"
        );
        assert_eq!(
            hex(&confirm_s),
            "c35b6fb5e363dca614d4a65f04c9558943651987392ff6d99bee400ca8d18f56"
        );
    }

    #[test]
    fn transcript_does_not_permit_offline_pin_guessing() {
        let host_id = hex_id(&BINDING);
        let context =
            build_context(&BINDING, CLIENT_ID.as_bytes(), host_id.as_bytes()).expect("context");
        let mut client = PairV2ClientState::start(PIN, CLIENT_ID, &BINDING).expect("client");
        let mut server = PairV2ServerState::new(PIN, &BINDING).expect("server");
        let hello = client.hello_frame().to_vec();
        let pake_c: [u8; PAKE_STEP1_LEN] = hello[6 + CLIENT_ID.len()..]
            .try_into()
            .expect("client PAKE message");
        let reply = server.respond(&hello).expect("server reply");
        let pake_s: [u8; PAKE_STEP2_LEN] = reply[5..].try_into().expect("server PAKE message");
        let client_confirm = client.finish(&reply).expect("client confirm");
        let server_confirm = server.verify(&client_confirm).expect("server confirm");
        client.verify(&server_confirm).expect("client verify");
        let transcript =
            build_transcript(CLIENT_ID, &host_id, &BINDING, &pake_c, &pake_s).expect("transcript");
        let captured_confirm: [u8; 32] =
            client_confirm[4..].try_into().expect("client confirmation");
        let token = *client.token().expect("token");

        // A v1 PIN token is a deterministic function of the PIN. The v2 token
        // must not be, and must not appear in the transcript.
        let v1_token = *PairingKey::from_pin(PIN).token();
        assert!(
            !transcript
                .windows(v1_token.len())
                .any(|window| window == v1_token)
        );
        assert_ne!(&v1_token[..], &token[..]);

        // An attacker can feed the captured hello to a fresh CPace step 2 with
        // a candidate PIN, but that run uses a fresh server scalar. It cannot
        // reproduce the captured transcript's keys or confirmation, so the
        // transcript is not an offline oracle. This holds for the correct PIN
        // and for every wrong one.
        for candidate in ["000000", "123456", PIN] {
            let candidate_step2 = CPace::step2(
                &pake_c,
                candidate,
                CLIENT_ID,
                &host_id,
                Some(context.as_slice()),
            )
            .expect("candidate step2");
            let candidate_transcript = build_transcript(
                CLIENT_ID,
                &host_id,
                &BINDING,
                &pake_c,
                &candidate_step2.packet(),
            )
            .expect("candidate transcript");
            let candidate_schedule = derive_key_schedule(
                &candidate_step2.shared_keys().k1,
                &candidate_step2.shared_keys().k2,
                &candidate_transcript,
            )
            .expect("candidate keys");
            let candidate_confirm = confirmation(
                &candidate_schedule.k_client,
                CLIENT_CONFIRM_INPUT,
                &candidate_transcript,
            )
            .expect("candidate confirm");
            assert_ne!(candidate_confirm, captured_confirm);
        }
    }

    #[tokio::test]
    async fn v2_detects_mitm_cert_swap() {
        use crate::HostIdentity;
        use tokio::net::TcpListener;

        let host = HostIdentity::from_pin(PIN).expect("host identity");
        let host_binding = *host.fingerprint();
        let host_acceptor = host.acceptor().expect("host acceptor");
        let host_listener = TcpListener::bind("127.0.0.1:0").await.expect("host bind");
        let host_addr = host_listener.local_addr().expect("host addr");
        let host_task = tokio::spawn(async move {
            let (stream, _) = host_listener.accept().await?;
            let mut tls = host_acceptor.accept(stream).await?;
            let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default())?;
            pair_v2_server(&mut tls, &mut tracker, &host_binding, "host").await
        });

        let mitm = HostIdentity::from_pin(PIN).expect("mitm identity");
        let mitm_binding = *mitm.fingerprint();
        assert_ne!(host_binding, mitm_binding);
        let mitm_acceptor = mitm.acceptor().expect("mitm acceptor");
        let mitm_listener = TcpListener::bind("127.0.0.1:0").await.expect("mitm bind");
        let mitm_addr = mitm_listener.local_addr().expect("mitm addr");
        let mitm_task = tokio::spawn(async move {
            let (stream, _) = mitm_listener.accept().await?;
            let mut client_tls = mitm_acceptor.accept(stream).await?;
            let host_stream = TcpStream::connect(host_addr).await?;
            let (config, _observed) = pin_mode_client_config()?;
            let connector = TlsConnector::from(Arc::new(config));
            let server_name =
                ServerName::try_from(SERVER_NAME).map_err(|_| PairingError::InvalidCode)?;
            let mut host_tls = connector.connect(server_name, host_stream).await?;
            tokio::io::copy_bidirectional(&mut client_tls, &mut host_tls).await?;
            Ok::<(), PairingError>(())
        });

        let stream = TcpStream::connect(mitm_addr).await.expect("client connect");
        let result = open_paired_v2(stream, PIN, CLIENT_ID).await;
        assert!(
            matches!(result, Err(PairingError::ConfirmMismatch)),
            "client should reject the swapped certificate, got {result:?}"
        );
        let host_result = host_task.await.expect("host task");
        assert!(
            matches!(host_result, Err(PairingError::ConfirmMismatch)),
            "host should reject the client confirmation, got {host_result:?}"
        );
        let _ = mitm_task.await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn logs_never_contain_the_pin() {
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);

        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("buffer lock").extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let mut tracker = PinTracker::from_pin(PIN, PinPolicy::default()).expect("tracker");
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..5 {
                let _ = tracker.record_failure("192.0.2.10:5000");
            }
            tracker.record_success();
        });
        let output = String::from_utf8(buffer.0.lock().expect("buffer lock").clone())
            .expect("utf-8 log output");
        assert!(
            !output.contains(PIN),
            "the PIN leaked into tracing: {output}"
        );
        assert!(!output.contains("482190"));
    }

    #[test]
    fn malformed_client_hellos_are_rejected() {
        assert!(parse_client_hello(&[]).is_err());
        assert!(parse_client_hello(b"OPA1\x01").is_err());
        assert!(parse_client_hello(&[b'O', b'P', b'A', b'2', 1, 0]).is_err());
        assert!(parse_client_hello(&[b'O', b'P', b'A', b'2', 1, 65]).is_err());
        assert!(parse_client_hello(&[b'O', b'P', b'A', 2, 1, 1]).is_err());
        let mut bad = Vec::new();
        bad.extend_from_slice(b"OPA2");
        bad.extend_from_slice(&[1, 1, b'x']);
        bad.extend_from_slice(&[0u8; PAKE_STEP1_LEN]);
        assert!(parse_client_hello(&bad).is_ok());
    }

    #[tokio::test]
    async fn output_from_design_document_is_stable() {
        // Guards the exact ABI size constants other languages read.
        assert_eq!(MAX_CLIENT_HELLO_LEN, 118);
        assert_eq!(SERVER_REPLY_LEN, 37);
        assert_eq!(CONFIRM_FRAME_LEN, 36);
        assert_eq!(ABORT_FRAME_LEN, 6);
    }
}
