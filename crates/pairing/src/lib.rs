//! Pinned TLS 1.3 pairing shared by OrchardPane hosts and clients.
//!
//! The pairing code is the Base64 encoding of exactly 64 bytes: the SHA-256
//! fingerprint of the host's self-signed leaf certificate followed by a
//! 256-bit client token. Clients pin the certificate and authenticate with
//! `OPA1` plus the token before any OPV1 bytes are exchanged.
//!
//! This mirrors `macos-host/Sources/OrchardPaneHost/PairingIdentity.swift`,
//! `PairedListener.swift`, and `PairedBridge.swift`. It deliberately does not
//! use the public PKI: the certificate is private to one host, and a different
//! certificate is never accepted.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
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
use zeroize::Zeroize;

#[cfg(feature = "ffi")]
pub mod ffi;
#[cfg(feature = "jni")]
pub mod jni;
pub mod v2;

pub use v2::{
    MAX_CLIENT_ID_LEN, OPA2_VERSION, PairV2Client, PairV2ClientState, PairV2Server,
    PairV2ServerState, PairingPolicy, PairingProtocol, PinPolicy, PinTracker, PinUpdate,
    ServerAuth, ServerPairing, accept_pairing, generate_client_id, open_paired_v2, pair_v2_client,
    pair_v2_server, validate_client_id,
};

/// The TLS server name used only to satisfy the client connector. The custom
/// verifier replaces hostname validation with the certificate pin.
pub const SERVER_NAME: &str = "orchardpane-paired-host";
/// Length of the decoded pairing code.
pub const PAIRING_KEY_LEN: usize = 64;
/// Maximum time a client gets to finish TLS and send the `OPA1` token.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    #[error("pairing code must be Base64 of exactly 64 bytes")]
    InvalidCode,
    #[error("pairing identity is incomplete; move {0} aside and pair again")]
    IncompleteIdentity(String),
    #[error("pairing code does not match this host's TLS identity")]
    KeyMismatch,
    #[error("client authentication rejected")]
    AuthenticationRejected,
    #[error("pairing confirmation mismatch")]
    ConfirmMismatch,
    #[error("pairing PIN expired or already used")]
    PinExpired,
    #[error("too many pairing attempts")]
    TooManyAttempts,
    #[error("legacy pairing rejected")]
    LegacyRejected,
    #[error("pairing PIN must be exactly 6 ASCII digits")]
    InvalidPin,
    #[error("unsupported pairing version {0}")]
    UnsupportedVersion(u8),
    #[error("malformed pairing message: {0}")]
    MalformedMessage(&'static str),
    #[error("unexpected pairing protocol")]
    UnexpectedProtocol,
    #[error("the TLS channel did not expose a certificate binding")]
    ChannelBindingUnavailable,
    #[error("pairing key derivation failed")]
    KeyDerivation,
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
    is_pin: bool,
}

impl std::fmt::Debug for PairingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairingKey")
            .field("fingerprint", &hex_prefix(&self.fingerprint))
            .field("is_pin", &self.is_pin)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl PairingKey {
    /// Parses a Base64 pairing code or 6-digit PIN.
    pub fn parse(code: &str) -> Result<Self, PairingError> {
        let trimmed = code.trim();
        if trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Ok(Self::from_pin(trimmed));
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
        let (fingerprint_bytes, token_bytes) = decoded
            .split_at_checked(32)
            .ok_or(PairingError::InvalidCode)?;
        fingerprint.copy_from_slice(fingerprint_bytes);
        token.copy_from_slice(token_bytes);
        Ok(Self {
            fingerprint,
            token,
            is_pin: false,
        })
    }

    /// Derives a deterministic pairing credential from a user 6-digit PIN.
    #[must_use]
    pub fn from_pin(pin: &str) -> Self {
        let trimmed = pin.trim();
        let mut hasher_tk = Sha256::new();
        hasher_tk.update(b"orchardpane-token-pin:");
        hasher_tk.update(trimmed.as_bytes());
        let token: [u8; 32] = hasher_tk.finalize().into();
        Self {
            fingerprint: [0u8; 32],
            token,
            is_pin: true,
        }
    }

    /// Whether this credential was derived from a numeric PIN.
    #[must_use]
    pub fn is_pin(&self) -> bool {
        self.is_pin
    }

    /// Builds a key from raw parts. Used by the host identity loader and tests.
    #[must_use]
    pub fn from_parts(fingerprint: [u8; 32], token: [u8; 32]) -> Self {
        Self {
            fingerprint,
            token,
            is_pin: false,
        }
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

impl Drop for PairingKey {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// A persistent host identity and pairing credential.
pub struct HostIdentity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    key: PairingKey,
}

impl std::fmt::Debug for HostIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostIdentity")
            .field("fingerprint", &hex_prefix(&self.key.fingerprint))
            .field("cert_der_len", &self.cert_der.len())
            .field("private_key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Drop for HostIdentity {
    fn drop(&mut self) {
        self.key_der.zeroize();
    }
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

    /// Creates an ephemeral host identity authenticated by a PIN.
    pub fn from_pin(pin: &str) -> Result<Self, PairingError> {
        let generated = generate_simple_self_signed(vec![SERVER_NAME.to_string()])?;
        let cert_der = generated.cert.der().to_vec();
        let key_der = generated.key_pair.serialize_der();
        let fingerprint: [u8; 32] = Sha256::digest(&cert_der).into();
        let mut key = PairingKey::from_pin(pin);
        key.fingerprint = fingerprint;
        Ok(Self {
            cert_der,
            key_der,
            key,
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

    /// Builds a TLS acceptor for this identity.
    pub fn acceptor(&self) -> Result<TlsAcceptor, PairingError> {
        Ok(TlsAcceptor::from(Arc::new(self.server_config()?)))
    }
}

/// Builds a TLS 1.3-only client configuration pinned to one certificate.
pub fn client_config(key: &PairingKey) -> Result<ClientConfig, PairingError> {
    pinned_client_config(*key.fingerprint(), key.is_pin(), None)
}

/// Builds a PIN-mode client configuration that accepts any certificate but
/// records the observed leaf hash for pairing v2 channel binding.
pub fn pin_mode_client_config() -> Result<(ClientConfig, ObservedCertificate), PairingError> {
    let observed = ObservedCertificate::default();
    let config = pinned_client_config([0u8; 32], true, Some(observed.clone()))?;
    Ok((config, observed))
}

fn pinned_client_config(
    fingerprint: [u8; 32],
    is_pin: bool,
    observed: Option<ObservedCertificate>,
) -> Result<ClientConfig, PairingError> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
            fingerprint,
            is_pin,
            observed,
            provider: provider(),
        }))
        .with_no_client_auth();
    Ok(config)
}

/// The leaf certificate hash seen by the PIN-mode TLS client.
#[derive(Debug, Clone, Default)]
pub struct ObservedCertificate {
    fingerprint: Arc<OnceLock<[u8; 32]>>,
}

impl ObservedCertificate {
    /// Returns the SHA-256 of the server leaf certificate once TLS has run.
    #[must_use]
    pub fn get(&self) -> Option<[u8; 32]> {
        self.fingerprint.get().copied()
    }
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
    is_pin: bool,
    observed: Option<ObservedCertificate>,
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
        if let Some(observed) = &self.observed {
            let _ = observed.fingerprint.set(actual);
        }
        if self.is_pin {
            return Ok(ServerCertVerified::assertion());
        }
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
            "orchardpane-pairing-{label}-{}-{unique}.key",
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

    #[tokio::test]
    async fn pin_pairing_handshake_succeeds_and_wrong_pin_fails() {
        let pin = "482190";
        let identity = HostIdentity::from_pin(pin).expect("identity from pin");
        let key = PairingKey::parse(pin).expect("parse pin");
        assert!(key.is_pin());
        assert_eq!(key.token(), identity.pairing_key().token());

        let acceptor = identity.acceptor().expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server_key = identity.pairing_key().clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut tls = accept_paired(&acceptor, stream, &server_key).await?;
            let mut hello = [0u8; 4];
            tls.read_exact(&mut hello).await?;
            tls.write_all(b"pin!").await?;
            Ok::<_, PairingError>(hello)
        });

        let stream = TcpStream::connect(address).await.expect("connect");
        let mut tls = open_paired(stream, &key)
            .await
            .expect("paired client with pin");
        tls.write_all(b"test").await.expect("write test");
        let mut reply = [0u8; 4];
        tls.read_exact(&mut reply).await.expect("reply");
        assert_eq!(&reply, b"pin!");
        assert_eq!(
            &server.await.expect("server task").expect("server"),
            b"test"
        );

        // Wrong PIN test
        let wrong_key = PairingKey::parse("123456").expect("parse wrong pin");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server_key2 = identity.pairing_key().clone();
        let acceptor2 = identity.acceptor().expect("acceptor");
        let server2 = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            accept_paired(&acceptor2, stream, &server_key2).await
        });
        let stream2 = TcpStream::connect(address).await.expect("connect");
        let client_result = open_paired(stream2, &wrong_key).await;
        assert!(client_result.is_err());
        assert!(server2.await.expect("server task").is_err());
    }
}
