//! Pinned TLS 1.3 pairing shared by Oyna hosts and clients.
//!
//! The pairing code is the Base64 encoding of exactly 64 bytes: the SHA-256
//! fingerprint of the host's self-signed leaf certificate followed by a
//! 256-bit client token. Clients pin the certificate and authenticate with
//! `OPA1` plus the token before any OYN1 bytes are exchanged.
//!
//! A 6-digit PIN mode used to exist next to this code. It was removed: the PIN
//! client accepted any server certificate and the token was a fast hash of the
//! PIN. [`PairingKey::parse`] now refuses a PIN with [`PairingError::PinRemoved`].
//! New pairings use `oyna-core`; a host and viewer paired with the long
//! code upgrade to device identities with the `OPA2` exchange below.
//!
//! This mirrors `macos-host/Sources/OynaHost/PairingIdentity.swift`,
//! `PairedListener.swift`, and `PairedBridge.swift`. It deliberately does not
//! use the public PKI: the certificate is private to one host, and a different
//! certificate is never accepted.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use oyna_core::{
    Identity, PairedPeer, Platform, UpgradeChannel, UpgradeHello, UpgradeRole,
    upgrade_channel_binding,
};
use rand::RngCore as _;
use rand::rngs::OsRng;
use rcgen::generate_simple_self_signed;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// The TLS server name used only to satisfy the client connector. The custom
/// verifier replaces hostname validation with the certificate pin.
pub const SERVER_NAME: &str = "oyna-paired-host";
/// Selected only by standalone hosts that accept OPA1 and cannot upgrade.
/// A missing selection leaves the viewer on its existing OPA2-first path.
pub const PINNED_ONLY_ALPN: &[u8] = b"oyna-opa1";
/// Length of the decoded pairing code.
pub const PAIRING_KEY_LEN: usize = 64;
/// Maximum time a client gets to finish TLS and send the `OPA1` token.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    #[error("pairing code must be Base64 of exactly 64 bytes")]
    InvalidCode,
    #[error("PIN pairing was removed because it was not secure; pair the devices again")]
    PinRemoved,
    #[error("identity upgrade failed: {0}")]
    Upgrade(String),
    #[error("pairing identity is incomplete; move {0} aside and pair again")]
    IncompleteIdentity(String),
    #[error("pairing code does not match this host's TLS identity")]
    KeyMismatch,
    #[error("client authentication rejected")]
    AuthenticationRejected,
    #[error("TLS error: {0}")]
    Tls(#[from] rustls::Error),
    #[error("certificate generation failed: {0}")]
    Certificate(#[from] rcgen::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// A decoded pairing credential: certificate pin plus client token.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingKey {
    fingerprint: [u8; 32],
    token: [u8; 32],
}

impl std::fmt::Debug for PairingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairingKey")
            .field("fingerprint", &hex_prefix(&self.fingerprint))
            .field("token", &"<redacted>")
            .finish()
    }
}

impl PairingKey {
    /// Parses a Base64 pairing code. A 6-digit PIN is refused.
    pub fn parse(code: &str) -> Result<Self, PairingError> {
        let trimmed = code.trim();
        if trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Err(PairingError::PinRemoved);
        }
        let decoded = STANDARD
            .decode(trimmed)
            .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
            .map_err(|_| PairingError::InvalidCode)?;
        if decoded.len() != PAIRING_KEY_LEN {
            return Err(PairingError::InvalidCode);
        }
        let mut fingerprint = [0u8; 32];
        let mut token = [0u8; 32];
        fingerprint.copy_from_slice(&decoded[..32]);
        token.copy_from_slice(&decoded[32..]);
        Ok(Self { fingerprint, token })
    }

    /// Builds a key from raw parts. Used by the host identity loader and tests.
    #[must_use]
    pub fn from_parts(fingerprint: [u8; 32], token: [u8; 32]) -> Self {
        Self { fingerprint, token }
    }

    /// SHA-256 fingerprint of the host's DER leaf certificate.
    #[must_use]
    pub fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Secret 256-bit client token.
    #[must_use]
    pub fn token(&self) -> &[u8; 32] {
        &self.token
    }

    /// Encodes the credential as the Base64 code shown to the user.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut bytes = Vec::with_capacity(PAIRING_KEY_LEN);
        bytes.extend_from_slice(&self.fingerprint);
        bytes.extend_from_slice(&self.token);
        STANDARD.encode(bytes)
    }
}

/// A persistent host identity and pairing credential.
#[derive(Debug)]
pub struct HostIdentity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    key: PairingKey,
}

impl HostIdentity {
    /// Loads the identity beside `key_file`, creating it when absent.
    ///
    /// The certificate and PKCS#8 private key live in `<key_file>.identity`.
    /// The Base64 pairing code is written to `key_file` itself.
    pub fn load_or_create(key_file: &Path) -> Result<Self, PairingError> {
        let identity_dir = identity_directory(key_file);
        fs::create_dir_all(&identity_dir)?;
        restrict_directory(&identity_dir);

        let cert_path = identity_dir.join("host.cert.der");
        let private_path = identity_dir.join("private-key.der");
        let cert_exists = cert_path.is_file();
        let private_exists = private_path.is_file();

        if cert_exists != private_exists {
            return Err(PairingError::IncompleteIdentity(
                identity_dir.display().to_string(),
            ));
        }
        if !cert_exists && key_file.exists() {
            // Regenerating the certificate would silently invalidate every
            // client that already pinned the old identity.
            return Err(PairingError::IncompleteIdentity(
                identity_dir.display().to_string(),
            ));
        }

        if !cert_exists {
            let generated = generate_simple_self_signed(vec![SERVER_NAME.to_string()])?;
            let cert_der = generated.cert.der().to_vec();
            let key_der = generated.key_pair.serialize_der();
            fs::write(&cert_path, &cert_der)?;
            fs::write(&private_path, &key_der)?;
            restrict_file(&cert_path);
            restrict_file(&private_path);
        }

        let cert_der = fs::read(&cert_path)?;
        let key_der = fs::read(&private_path)?;
        let fingerprint: [u8; 32] = Sha256::digest(&cert_der).into();

        let token = if key_file.is_file() {
            let code = fs::read_to_string(key_file)?;
            let key = PairingKey::parse(&code)?;
            if key.fingerprint != fingerprint {
                return Err(PairingError::KeyMismatch);
            }
            key.token
        } else {
            let mut token = [0u8; 32];
            OsRng.fill_bytes(&mut token);
            let key = PairingKey::from_parts(fingerprint, token);
            fs::write(key_file, format!("{}\n", key.encode()))?;
            restrict_file(key_file);
            token
        };

        Ok(Self {
            cert_der,
            key_der,
            key: PairingKey::from_parts(fingerprint, token),
        })
    }

    /// The decoded pairing credential, including the client token.
    #[must_use]
    pub fn pairing_key(&self) -> &PairingKey {
        &self.key
    }

    /// Base64 pairing code suitable for a trusted transfer to a client.
    #[must_use]
    pub fn pairing_code(&self) -> String {
        self.key.encode()
    }

    /// Path of the certificate pin, for diagnostics only.
    #[must_use]
    pub fn fingerprint(&self) -> &[u8; 32] {
        self.key.fingerprint()
    }

    /// Builds a TLS 1.3-only server configuration.
    pub fn server_config(&self) -> Result<ServerConfig, PairingError> {
        let certificate = CertificateDer::from(self.cert_der.clone());
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));
        let config = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], private_key)?;
        Ok(config)
    }

    /// Only for listeners using [`accept_paired`]. Upgrade-capable listeners
    /// and relays must not speak for the host behind them.
    pub fn pinned_only_acceptor(&self) -> Result<TlsAcceptor, PairingError> {
        let mut config = self.server_config()?;
        config.alpn_protocols.push(PINNED_ONLY_ALPN.to_vec());
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    /// Builds a TLS acceptor for this identity.
    pub fn acceptor(&self) -> Result<TlsAcceptor, PairingError> {
        Ok(TlsAcceptor::from(Arc::new(self.server_config()?)))
    }
}

/// Opt in to learning the standalone host's login protocol in the same
/// authenticated TLS flight as its certificate. Still requires token proof.
pub fn start_pinned_client(
    key: &PairingKey,
) -> Result<oyna_core::StreamSession, oyna_core::SessionError> {
    let mut config = oyna_core::legacy_client_config(*key.fingerprint())?;
    Arc::make_mut(&mut config)
        .alpn_protocols
        .push(PINNED_ONLY_ALPN.to_vec());
    oyna_core::StreamSession::legacy_client(config)
}

/// Builds a TLS 1.3-only client configuration pinned to one certificate.
pub fn client_config(key: &PairingKey) -> Result<ClientConfig, PairingError> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
            fingerprint: *key.fingerprint(),
            provider: provider(),
        }))
        .with_no_client_auth();
    Ok(config)
}

/// Connects, completes TLS 1.3, and authenticates a paired host.
pub async fn open_paired(
    stream: TcpStream,
    key: &PairingKey,
) -> Result<TlsStream<TcpStream>, PairingError> {
    let connector = TlsConnector::from(Arc::new(client_config(key)?));
    let server_name = ServerName::try_from(SERVER_NAME).map_err(|_| PairingError::InvalidCode)?;
    let mut tls = connector.connect(server_name, stream).await?;
    authenticate_client(&mut tls, key.token()).await?;
    Ok(tls)
}

/// Accepts a client, completes TLS 1.3, and verifies the `OPA1` token.
pub async fn accept_paired(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
    key: &PairingKey,
) -> Result<ServerTlsStream<TcpStream>, PairingError> {
    let mut tls = acceptor.accept(stream).await?;
    authenticate_server(&mut tls, key.token()).await?;
    Ok(tls)
}

/// Client half of the `OPA1` handshake.
pub async fn authenticate_client<S>(stream: &mut S, token: &[u8; 32]) -> Result<(), PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut message = [0u8; 36];
    message[..4].copy_from_slice(b"OPA1");
    message[4..].copy_from_slice(token);
    stream.write_all(&message).await?;
    stream.flush().await?;
    let mut reply = [0u8; 5];
    stream.read_exact(&mut reply).await?;
    if &reply[..4] == b"OPA1" && reply[4] == 1 {
        Ok(())
    } else {
        Err(PairingError::AuthenticationRejected)
    }
}

/// Host half of the `OPA1` handshake.
pub async fn authenticate_server<S>(stream: &mut S, token: &[u8; 32]) -> Result<(), PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut message = [0u8; 36];
    stream.read_exact(&mut message).await?;
    if &message[..4] != b"OPA1" || !constant_time_eq(&message[4..], token) {
        return Err(PairingError::AuthenticationRejected);
    }
    stream.write_all(b"OPA1\x01").await?;
    stream.flush().await?;
    Ok(())
}

/// This device's side of the identity upgrade: who we are on the pinned channel.
#[derive(Debug, Clone, Copy)]
pub struct UpgradeIdentity<'a> {
    pub identity: &'a Identity,
    pub name: &'a str,
    pub platform: Platform,
}

/// The device on the other end of a successful upgrade. Store it with
/// `TrustStore::add_paired`, then forget the long code's token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeOutcome {
    pub peer: PairedPeer,
    pub platform: Platform,
}

const MAGIC_UPGRADE: &[u8] = b"OPA2";
const MAX_UPGRADE_FRAME: usize = 256;

fn upgrade_error(error: impl std::fmt::Display) -> PairingError {
    PairingError::Upgrade(error.to_string())
}

async fn write_frame<S: AsyncWrite + Unpin>(
    stream: &mut S,
    bytes: &[u8],
) -> Result<(), PairingError> {
    let len = u16::try_from(bytes.len()).map_err(upgrade_error)?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(bytes).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> Result<Vec<u8>, PairingError> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len).await?;
    let len = usize::from(u16::from_be_bytes(len));
    if len > MAX_UPGRADE_FRAME {
        return Err(upgrade_error("frame too large"));
    }
    let mut bytes = vec![0u8; len];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// Client half of `OPA2` on an established pinned TLS stream: the token check,
/// then the identity upgrade. `binding` is the TLS exporter value from
/// `oyna_core::upgrade_channel_binding`.
pub async fn authenticate_upgrading_client<S>(
    tls: &mut S,
    key: &PairingKey,
    me: &UpgradeIdentity<'_>,
    binding: [u8; 32],
) -> Result<UpgradeOutcome, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let channel = UpgradeChannel {
        pinned_fingerprint: *key.fingerprint(),
        binding,
    };
    let mut message = [0u8; 36];
    message[..4].copy_from_slice(MAGIC_UPGRADE);
    message[4..].copy_from_slice(key.token());
    tls.write_all(&message).await?;
    tls.flush().await?;
    let mut reply = [0u8; 5];
    tls.read_exact(&mut reply).await?;
    if &reply[..4] != MAGIC_UPGRADE || reply[4] != 1 {
        return Err(PairingError::AuthenticationRejected);
    }

    let hello = UpgradeHello::new(
        me.identity,
        me.name,
        me.platform,
        UpgradeRole::Viewer,
        &channel,
    )
    .map_err(upgrade_error)?;
    write_frame(tls, &hello.encode()).await?;
    let host_hello = UpgradeHello::decode(&read_frame(tls).await?).map_err(upgrade_error)?;
    let (peer, platform) = host_hello
        .verify(UpgradeRole::Host, &channel)
        .map_err(upgrade_error)?;
    Ok(UpgradeOutcome { peer, platform })
}

/// Client half of `OPA2`: the token check, then the identity upgrade.
///
/// A host from before the upgrade closes the connection on the unknown magic;
/// the caller then connects again with [`open_paired`] (see
/// [`open_paired_auto`]).
pub async fn open_paired_upgrading(
    stream: TcpStream,
    key: &PairingKey,
    me: &UpgradeIdentity<'_>,
) -> Result<(TlsStream<TcpStream>, UpgradeOutcome), PairingError> {
    let connector = TlsConnector::from(Arc::new(client_config(key)?));
    let server_name = ServerName::try_from(SERVER_NAME).map_err(|_| PairingError::InvalidCode)?;
    let mut tls = connector.connect(server_name, stream).await?;
    let binding = upgrade_channel_binding(&**tls.get_ref().1).map_err(upgrade_error)?;
    let outcome = authenticate_upgrading_client(&mut tls, key, me, binding).await?;
    Ok((tls, outcome))
}

/// Connects with the identity upgrade when the host supports it and falls back
/// to plain `OPA1` for hosts that do not. `connect` opens a fresh TCP stream
/// each time it is called. The outcome is `None` for an old host.
pub async fn open_paired_auto<F, Fut>(
    mut connect: F,
    key: &PairingKey,
    me: Option<&UpgradeIdentity<'_>>,
) -> Result<(TlsStream<TcpStream>, Option<UpgradeOutcome>), PairingError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<TcpStream>>,
{
    if let Some(me) = me {
        match open_paired_upgrading(connect().await?, key, me).await {
            Ok((tls, outcome)) => return Ok((tls, Some(outcome))),
            Err(error) => {
                tracing::info!(%error, "identity upgrade not available; using the pairing code only");
            }
        }
    }
    Ok((open_paired(connect().await?, key).await?, None))
}

/// Host half on an established pinned TLS stream: accepts both `OPA1` (legacy)
/// and `OPA2` (upgrade) clients. With `me` set, an `OPA2` client gets the
/// identity exchange; without it, `OPA2` is refused like any unknown magic.
pub async fn authenticate_upgradable_server<S>(
    tls: &mut S,
    key: &PairingKey,
    me: Option<&UpgradeIdentity<'_>>,
    binding: [u8; 32],
) -> Result<Option<UpgradeOutcome>, PairingError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut message = [0u8; 36];
    tls.read_exact(&mut message).await?;
    if !constant_time_eq(&message[4..], key.token()) {
        return Err(PairingError::AuthenticationRejected);
    }
    if &message[..4] == b"OPA1" {
        tls.write_all(b"OPA1\x01").await?;
        tls.flush().await?;
        return Ok(None);
    }
    let (true, Some(me)) = (message[..4] == *MAGIC_UPGRADE, me) else {
        return Err(PairingError::AuthenticationRejected);
    };
    let channel = UpgradeChannel {
        pinned_fingerprint: *key.fingerprint(),
        binding,
    };
    tls.write_all(b"OPA2\x01").await?;
    tls.flush().await?;
    let viewer_hello = UpgradeHello::decode(&read_frame(tls).await?).map_err(upgrade_error)?;
    let (peer, platform) = viewer_hello
        .verify(UpgradeRole::Viewer, &channel)
        .map_err(upgrade_error)?;
    let hello = UpgradeHello::new(
        me.identity,
        me.name,
        me.platform,
        UpgradeRole::Host,
        &channel,
    )
    .map_err(upgrade_error)?;
    write_frame(tls, &hello.encode()).await?;
    Ok(Some(UpgradeOutcome { peer, platform }))
}

/// Host half: accepts both `OPA1` (legacy) and `OPA2` (upgrade) clients.
pub async fn accept_paired_upgradable(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
    key: &PairingKey,
    me: Option<&UpgradeIdentity<'_>>,
) -> Result<(ServerTlsStream<TcpStream>, Option<UpgradeOutcome>), PairingError> {
    let mut tls = acceptor.accept(stream).await?;
    let binding = upgrade_channel_binding(&**tls.get_ref().1).map_err(upgrade_error)?;
    let outcome = authenticate_upgradable_server(&mut tls, key, me, binding).await?;
    Ok((tls, outcome))
}

/// Compares two byte slices without an early exit.
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn identity_directory(key_file: &Path) -> PathBuf {
    let mut path = key_file.as_os_str().to_os_string();
    path.push(".identity");
    PathBuf::from(path)
}

fn restrict_directory(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o700)) {
            tracing::warn!(?error, "fs::set_permissions failed");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            tracing::warn!(?error, "fs::set_permissions failed");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn hex_prefix(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(16);
    for byte in bytes.iter().take(8) {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[derive(Debug)]
struct PinnedVerifier {
    fingerprint: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if constant_time_eq(&actual, &self.fingerprint) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "pairing certificate pin mismatch".to_string(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn temporary_key_file(label: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!(
            "oyna-pairing-{label}-{}-{unique}.key",
            std::process::id()
        ))
    }

    fn cleanup(key_file: &Path) {
        let _ = fs::remove_file(key_file);
        let _ = fs::remove_dir_all(identity_directory(key_file));
    }

    #[test]
    fn pairing_code_round_trips() {
        let key = PairingKey::from_parts([7u8; 32], [9u8; 32]);
        let code = key.encode();
        assert_eq!(code.len(), 88);
        assert_eq!(
            PairingKey::parse(&format!("  {code}\n")).expect("code"),
            key
        );
        assert!(PairingKey::parse("not-base64").is_err());
        assert!(PairingKey::parse(&STANDARD.encode([0u8; 63])).is_err());
    }

    #[test]
    fn identity_is_stable_and_bound_to_the_code() {
        let key_file = temporary_key_file("stable");
        let first = HostIdentity::load_or_create(&key_file).expect("create identity");
        let code = first.pairing_code();
        let second = HostIdentity::load_or_create(&key_file).expect("reload identity");
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(code, second.pairing_code());
        assert_eq!(first.pairing_key(), second.pairing_key());
        cleanup(&key_file);
    }

    #[test]
    fn only_an_explicit_verified_pin_only_listener_selects_opa1() {
        let file = temporary_key_file("pinned-protocol");
        let host = HostIdentity::load_or_create(&file).expect("identity");
        let key = host.pairing_key();
        let standalone = host.pinned_only_acceptor().expect("standalone");
        let ordinary = host.acceptor().expect("upgrade capable");
        let handshake = |acceptor: &TlsAcceptor, mut client: oyna_core::StreamSession| {
            let mut server =
                rustls::ServerConnection::new(acceptor.config().clone()).expect("server");
            assert_eq!(client.negotiated_protocol(), None);
            let hello = client.take_outgoing().expect("hello");
            server.read_tls(&mut hello.as_slice()).expect("read");
            server.process_new_packets().expect("handshake");
            let mut flight = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut flight).expect("server flight");
            }
            let result = client.receive(&flight);
            if result.is_ok() {
                assert!(!client.is_handshaking());
            }
            (
                result.is_ok(),
                client.negotiated_protocol().map(<[u8]>::to_vec),
            )
        };
        assert_eq!(
            handshake(&standalone, start_pinned_client(key).expect("viewer")),
            (true, Some(PINNED_ONLY_ALPN.to_vec()))
        );
        assert_eq!(
            handshake(&ordinary, start_pinned_client(key).expect("viewer")),
            (true, None)
        );
        let old = oyna_core::legacy_client_config(*key.fingerprint()).expect("config");
        assert_eq!(
            handshake(
                &standalone,
                oyna_core::StreamSession::legacy_client(old).expect("legacy")
            ),
            (true, None)
        );
        let wrong = PairingKey::from_parts([0; 32], *key.token());
        assert_eq!(
            handshake(&standalone, start_pinned_client(&wrong).expect("viewer")),
            (false, None)
        );
        cleanup(&file);
    }

    #[tokio::test]
    async fn tls_handshake_and_authentication_succeed() {
        let key_file = temporary_key_file("handshake");
        let identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = identity.pairing_key().clone();
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server_key = key.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut tls = accept_paired(&acceptor, stream, &server_key).await?;
            let mut hello = [0u8; 4];
            tls.read_exact(&mut hello).await?;
            tls.write_all(b"pong").await?;
            Ok::<_, PairingError>(hello)
        });

        let stream = TcpStream::connect(address).await.expect("connect");
        let mut tls = open_paired(stream, &key).await.expect("paired client");
        tls.write_all(b"ping").await.expect("hello");
        let mut reply = [0u8; 4];
        tls.read_exact(&mut reply).await.expect("reply");
        assert_eq!(&reply, b"pong");
        assert_eq!(
            &server.await.expect("server task").expect("server"),
            b"ping"
        );
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn wrong_token_is_rejected() {
        let key_file = temporary_key_file("token");
        let identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = identity.pairing_key().clone();
        let wrong = PairingKey::from_parts(*key.fingerprint(), [0xAA; 32]);
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            accept_paired(&acceptor, stream, &key).await
        });

        let stream = TcpStream::connect(address).await.expect("connect");
        let result = open_paired(stream, &wrong).await;
        assert!(result.is_err());
        assert!(server.await.expect("server task").is_err());
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn wrong_certificate_is_rejected() {
        let first_file = temporary_key_file("pin-a");
        let second_file = temporary_key_file("pin-b");
        let identity = HostIdentity::load_or_create(&first_file).expect("identity");
        let other = HostIdentity::load_or_create(&second_file).expect("other identity");
        assert_ne!(identity.fingerprint(), other.fingerprint());
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            acceptor.accept(stream).await
        });

        let stream = TcpStream::connect(address).await.expect("connect");
        let result = open_paired(stream, other.pairing_key()).await;
        assert!(result.is_err());
        let _ = server.await;
        cleanup(&first_file);
        cleanup(&second_file);
    }

    #[test]
    fn a_pin_is_refused_with_a_clear_error() {
        for pin in [
            "123456", " 482190
", "000000",
        ] {
            assert!(matches!(
                PairingKey::parse(pin),
                Err(PairingError::PinRemoved)
            ));
        }
        // Other short digit strings are just invalid codes.
        assert!(matches!(
            PairingKey::parse("12345"),
            Err(PairingError::InvalidCode)
        ));
    }

    #[tokio::test]
    async fn a_token_derived_from_a_pin_does_not_open_a_host() {
        // What an old PIN client sent: SHA-256("oyna-token-pin:" + PIN),
        // with the host's real certificate pin.
        let key_file = temporary_key_file("pin-token");
        let identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let host_key = identity.pairing_key().clone();
        let pin_token: [u8; 32] = Sha256::digest(b"oyna-token-pin:123456").into();
        let old_client = PairingKey::from_parts(*host_key.fingerprint(), pin_token);
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            accept_paired(&acceptor, stream, &host_key).await
        });

        let stream = TcpStream::connect(address).await.expect("connect");
        assert!(open_paired(stream, &old_client).await.is_err());
        assert!(server.await.expect("server task").is_err());
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn a_client_that_does_not_know_the_certificate_cannot_connect_at_all() {
        // The old PIN client accepted any certificate. A pin of all zeros, as
        // that client used, must now fail the handshake outright.
        let key_file = temporary_key_file("zero-pin");
        let identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            acceptor.accept(stream).await.map(|_| ())
        });

        let zero = PairingKey::from_parts([0u8; 32], [0u8; 32]);
        let stream = TcpStream::connect(address).await.expect("connect");
        assert!(open_paired(stream, &zero).await.is_err());
        let _ = server.await;
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn plaintext_client_is_rejected_by_a_paired_host() {
        let key_file = temporary_key_file("plaintext");
        let identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let host_key = identity.pairing_key().clone();
        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            accept_paired(&acceptor, stream, &host_key).await
        });

        // An unpaired viewer speaks OYN1 straight over TCP.
        let mut stream = TcpStream::connect(address).await.expect("connect");
        stream.write_all(b"OYN1 ").await.expect("write");
        assert!(server.await.expect("server task").is_err());
        cleanup(&key_file);
    }

    // ---- identity upgrade ----

    struct Device {
        identity: Identity,
        _dir: tempfile::TempDir,
    }

    fn device() -> Device {
        let dir = tempfile::tempdir().expect("dir");
        let store = oyna_core::testing::MemoryKeyStore::new();
        let identity = Identity::load_or_create(&store, dir.path()).expect("identity");
        Device {
            identity,
            _dir: dir,
        }
    }

    fn me<'a>(d: &'a Device, name: &'a str) -> UpgradeIdentity<'a> {
        UpgradeIdentity {
            identity: &d.identity,
            name,
            platform: Platform::Windows,
        }
    }

    type HostResults = Vec<Result<Option<UpgradeOutcome>, PairingError>>;

    async fn upgradable_host(
        host_dev: Device,
        identity: HostIdentity,
        support_upgrade: bool,
        connections: usize,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<HostResults>) {
        let acceptor = identity.acceptor().expect("acceptor");
        let key = identity.pairing_key().clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            let mut results = Vec::new();
            for _ in 0..connections {
                let (stream, _) = listener.accept().await.expect("accept");
                let me = UpgradeIdentity {
                    identity: &host_dev.identity,
                    name: "Study PC",
                    platform: Platform::Windows,
                };
                let result = accept_paired_upgradable(
                    &acceptor,
                    stream,
                    &key,
                    support_upgrade.then_some(&me),
                )
                .await
                .map(|(_, outcome)| outcome);
                results.push(result);
            }
            results
        });
        (address, task)
    }

    #[tokio::test]
    async fn long_code_pairings_upgrade_to_identities() {
        let key_file = temporary_key_file("upgrade");
        let host_identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = host_identity.pairing_key().clone();
        let (host_dev, viewer_dev) = (device(), device());
        let host_key = host_dev.identity.public_key().to_vec();
        let (address, server) = upgradable_host(host_dev, host_identity, true, 1).await;

        let stream = TcpStream::connect(address).await.expect("connect");
        let (_tls, outcome) = open_paired_upgrading(stream, &key, &me(&viewer_dev, "Laptop"))
            .await
            .expect("upgrade");
        assert_eq!(outcome.peer.public_key.as_slice(), host_key.as_slice());
        assert_eq!(outcome.peer.name, "Study PC");

        let results = server.await.expect("server");
        let host_saw = results[0]
            .as_ref()
            .expect("accepted")
            .as_ref()
            .expect("outcome");
        assert_eq!(
            host_saw.peer.public_key.as_slice(),
            viewer_dev.identity.public_key()
        );
        assert_eq!(host_saw.peer.name, "Laptop");
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn an_upgrading_host_still_serves_legacy_clients() {
        let key_file = temporary_key_file("legacy-ok");
        let host_identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = host_identity.pairing_key().clone();
        let (address, server) = upgradable_host(device(), host_identity, true, 1).await;

        let stream = TcpStream::connect(address).await.expect("connect");
        open_paired(stream, &key).await.expect("legacy client");
        let results = server.await.expect("server");
        assert!(matches!(results[0], Ok(None)));
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn a_new_viewer_falls_back_to_an_old_host() {
        let key_file = temporary_key_file("old-host");
        let host_identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = host_identity.pairing_key().clone();
        // The host has no upgrade support, like one from before this change.
        let (address, server) = upgradable_host(device(), host_identity, false, 2).await;
        let viewer = device();

        let (_tls, outcome) = open_paired_auto(
            || TcpStream::connect(address),
            &key,
            Some(&me(&viewer, "Laptop")),
        )
        .await
        .expect("auto");
        assert!(outcome.is_none(), "an old host cannot upgrade");
        let results = server.await.expect("server");
        assert!(results[0].is_err(), "first try refused the unknown magic");
        assert!(matches!(results[1], Ok(None)));
        cleanup(&key_file);
    }

    #[tokio::test]
    async fn the_upgrade_needs_the_right_token() {
        let key_file = temporary_key_file("upgrade-token");
        let host_identity = HostIdentity::load_or_create(&key_file).expect("identity");
        let key = host_identity.pairing_key().clone();
        let wrong = PairingKey::from_parts(*key.fingerprint(), [0xAA; 32]);
        let (address, server) = upgradable_host(device(), host_identity, true, 1).await;
        let viewer = device();

        let stream = TcpStream::connect(address).await.expect("connect");
        assert!(
            open_paired_upgrading(stream, &wrong, &me(&viewer, "Laptop"))
                .await
                .is_err()
        );
        assert!(server.await.expect("server")[0].is_err());
        cleanup(&key_file);
    }
}
