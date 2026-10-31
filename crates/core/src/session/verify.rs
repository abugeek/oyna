//! rustls hooks that bind TLS 1.3 to device identity keys.

use std::fmt;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::ResolvesClientCert;
use rustls::crypto::ring::default_provider;
use rustls::crypto::{verify_tls13_signature, CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureAlgorithm,
    SignatureScheme,
};

use super::der::ed25519_public_key;
use crate::identity::{Identity, PUBLIC_KEY_LEN};
use crate::trust::TrustStore;

/// Decides whether a peer's identity key may open a session.
pub trait PeerPolicy: Send + Sync + fmt::Debug {
    fn is_trusted(&self, public_key: &[u8; PUBLIC_KEY_LEN]) -> bool;
}

/// A shared trust store, as the apps hold it. A poisoned lock trusts no one.
impl PeerPolicy for Mutex<TrustStore> {
    fn is_trusted(&self, public_key: &[u8; PUBLIC_KEY_LEN]) -> bool {
        self.lock()
            .is_ok_and(|store| store.device(public_key).is_some() && !store.is_revoked(public_key))
    }
}

/// Whom a connection accepts.
#[derive(Clone, Debug)]
pub enum PeerVerification {
    /// Only keys the policy trusts: every normal session.
    Trusted(Arc<dyn PeerPolicy>),
    /// Any well-formed device key. For the first connection of a pairing only:
    /// the handshake still proves the peer holds the key it presents, and the
    /// pairing exchange (bound to this connection) decides whether to trust it.
    AnyKeyForPairing,
}

#[derive(Debug)]
pub(super) struct Verifier {
    peers: PeerVerification,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Verifier {
    pub(super) fn new(peers: PeerVerification) -> Self {
        Self {
            peers,
            algorithms: provider().signature_verification_algorithms,
        }
    }

    fn check(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
    ) -> Result<(), Error> {
        if !intermediates.is_empty() {
            return Err(Error::InvalidCertificate(CertificateError::BadEncoding));
        }
        let key = ed25519_public_key(end_entity)
            .ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))?;
        match &self.peers {
            PeerVerification::AnyKeyForPairing => Ok(()),
            PeerVerification::Trusted(policy) if policy.is_trusted(&key) => Ok(()),
            PeerVerification::Trusted(_) => Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
        }
    }
}

pub(super) fn provider() -> Arc<CryptoProvider> {
    Arc::new(default_provider())
}

fn tls12_refused() -> Error {
    Error::General("TLS 1.2 is not allowed".into())
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(end_entity, intermediates)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

impl ClientCertVerifier for Verifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(end_entity, intermediates)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// The identity key as a rustls signing key: handshake signatures come from the
/// `Identity`, and no private key bytes are handed to rustls.
#[derive(Debug)]
struct IdentityKey(Arc<Identity>);

#[derive(Debug)]
struct IdentitySigner(Arc<Identity>);

impl SigningKey for IdentityKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SignatureScheme::ED25519)
            .then(|| Box::new(IdentitySigner(Arc::clone(&self.0))) as Box<dyn Signer>)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ED25519
    }
}

impl Signer for IdentitySigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(self.0.sign(message).to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

/// Presents this device's certificate on either side of a connection.
#[derive(Debug)]
pub(super) struct Credentials(Arc<CertifiedKey>);

impl Credentials {
    pub(super) fn new(identity: &Arc<Identity>) -> Self {
        let certificate = CertificateDer::from(identity.certificate_der().to_vec());
        Self(Arc::new(CertifiedKey::new(
            vec![certificate],
            Arc::new(IdentityKey(Arc::clone(identity))),
        )))
    }
}

impl ResolvesServerCert for Credentials {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

impl ResolvesClientCert for Credentials {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        sigschemes
            .contains(&SignatureScheme::ED25519)
            .then(|| Arc::clone(&self.0))
    }

    fn has_certs(&self) -> bool {
        true
    }
}
