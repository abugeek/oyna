#![allow(clippy::unwrap_used)]

use std::collections::HashSet;
use std::sync::Mutex;

use rustls::{ClientConnection, ConnectionCommon, ServerConnection, SideData};

use super::*;
use crate::pairing::{Message, PairingError, PairingSession};
use crate::testing::MemoryKeyStore;

struct Device {
    identity: Arc<Identity>,
    _dir: tempfile::TempDir,
}

impl Device {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap();
        Self {
            identity: Arc::new(identity),
            _dir: dir,
        }
    }

    fn key(&self) -> [u8; PUBLIC_KEY_LEN] {
        let mut k = [0u8; PUBLIC_KEY_LEN];
        k.copy_from_slice(self.identity.public_key());
        k
    }
}

/// A mutable set of trusted keys, so tests can revoke between handshakes.
#[derive(Debug, Default)]
struct Keys(Mutex<HashSet<[u8; PUBLIC_KEY_LEN]>>);

impl Keys {
    fn trusting(keys: &[[u8; PUBLIC_KEY_LEN]]) -> Arc<Self> {
        Arc::new(Self(Mutex::new(keys.iter().copied().collect())))
    }
}

impl PeerPolicy for Keys {
    fn is_trusted(&self, key: &[u8; PUBLIC_KEY_LEN]) -> bool {
        self.0.lock().unwrap().contains(key)
    }
}

fn move_bytes<A: SideData, B: SideData>(
    from: &mut ConnectionCommon<A>,
    to: &mut ConnectionCommon<B>,
) -> Result<bool, rustls::Error> {
    let mut buffer = Vec::new();
    while from.wants_write() {
        from.write_tls(&mut buffer).unwrap();
    }
    if buffer.is_empty() {
        return Ok(false);
    }
    let mut cursor = &buffer[..];
    while !cursor.is_empty() {
        if to.read_tls(&mut cursor).unwrap() == 0 {
            break;
        }
        to.process_new_packets()?;
    }
    Ok(true)
}

fn connect(
    client: &Device,
    client_peers: PeerVerification,
    server: &Device,
    server_peers: PeerVerification,
) -> Result<(ClientConnection, ServerConnection), rustls::Error> {
    let mut c = ClientConnection::new(
        client_config(&client.identity, client_peers).unwrap(),
        server_name(),
    )?;
    let mut s = ServerConnection::new(server_config(&server.identity, server_peers).unwrap())?;
    for _ in 0..20 {
        let a = move_bytes(&mut c, &mut s)?;
        let b = move_bytes(&mut s, &mut c)?;
        if !a && !b {
            break;
        }
    }
    assert!(
        !c.is_handshaking() && !s.is_handshaking(),
        "handshake stalled"
    );
    Ok((c, s))
}

/// The handshake must fail because the peer's key is not trusted, not for some
/// unrelated reason.
fn assert_refused<T>(result: Result<T, rustls::Error>) {
    let outcome = result.map(|_| ());
    assert!(
        matches!(
            outcome,
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure
            ))
        ),
        "expected an untrusted-key refusal, got {outcome:?}"
    );
}

fn trusted(keys: &Arc<Keys>) -> PeerVerification {
    PeerVerification::Trusted(keys.clone())
}

#[test]
fn trusted_devices_connect_and_see_each_others_identity() {
    let (a, b) = (Device::new(), Device::new());
    let (client, server) = connect(
        &a,
        trusted(&Keys::trusting(&[b.key()])),
        &b,
        trusted(&Keys::trusting(&[a.key()])),
    )
    .unwrap();
    assert_eq!(peer_public_key(client.peer_certificates()), Some(b.key()));
    assert_eq!(peer_public_key(server.peer_certificates()), Some(a.key()));
}

#[test]
fn a_server_refuses_a_client_it_does_not_trust() {
    let (a, b) = (Device::new(), Device::new());
    let result = connect(
        &a,
        PeerVerification::AnyKeyForPairing,
        &b,
        trusted(&Keys::trusting(&[])),
    );
    assert_refused(result);
}

#[test]
fn a_client_refuses_a_server_it_does_not_trust() {
    let (a, b) = (Device::new(), Device::new());
    let result = connect(
        &a,
        trusted(&Keys::trusting(&[])),
        &b,
        PeerVerification::AnyKeyForPairing,
    );
    assert_refused(result);
}

#[test]
fn a_revoked_key_is_refused_on_the_next_connection() {
    let (a, b) = (Device::new(), Device::new());
    let b_trusts = Keys::trusting(&[a.key()]);
    let a_trusts = Keys::trusting(&[b.key()]);
    assert!(connect(&a, trusted(&a_trusts), &b, trusted(&b_trusts)).is_ok());
    b_trusts.0.lock().unwrap().remove(&a.key());
    assert_refused(connect(&a, trusted(&a_trusts), &b, trusted(&b_trusts)));
}

#[test]
fn a_third_device_cannot_pass_as_a_trusted_one() {
    let (a, b, mallory) = (Device::new(), Device::new(), Device::new());
    // The server trusts `a` only; Mallory connects with her own key.
    let result = connect(
        &mallory,
        PeerVerification::AnyKeyForPairing,
        &b,
        trusted(&Keys::trusting(&[a.key()])),
    );
    assert_refused(result);
}

#[test]
fn session_keys_match_on_both_ends_and_differ_per_connection() {
    let (a, b) = (Device::new(), Device::new());
    let peers = |k: &Device| trusted(&Keys::trusting(&[k.key()]));
    let (c1, s1) = connect(&a, peers(&b), &b, peers(&a)).unwrap();
    let (c2, s2) = connect(&a, peers(&b), &b, peers(&a)).unwrap();

    let (kc1, ks1) = (session_keys(&c1).unwrap(), session_keys(&s1).unwrap());
    let (kc2, ks2) = (session_keys(&c2).unwrap(), session_keys(&s2).unwrap());
    assert_eq!(kc1, ks1);
    assert_eq!(kc2, ks2);
    assert_ne!(kc1.media_secret, kc2.media_secret);
    assert_ne!(kc1.nonce, kc2.nonce);
    assert_ne!(kc1.media_secret[..], kc1.nonce[..]);
    // The pairing binding is a different secret from the media key.
    assert_ne!(pairing_channel_binding(&c1).unwrap(), kc1.media_secret);
}

/// Plan 16 MD1: every extra display stream gets its own secret from the same
/// session, both ends agree, and no two streams share a nonce space.
#[test]
fn extra_stream_keys_are_per_stream_and_match_on_both_ends() {
    let (a, b) = (Device::new(), Device::new());
    let peers = |k: &Device| trusted(&Keys::trusting(&[k.key()]));
    let (client, server) = connect(&a, peers(&b), &b, peers(&a)).unwrap();

    let session = session_keys(&client).unwrap();
    let mut seen = std::collections::HashSet::new();
    seen.insert(session.media_secret);
    for stream_id in 1..=3u8 {
        let kc = stream_session_keys(&client, stream_id).unwrap();
        let ks = stream_session_keys(&server, stream_id).unwrap();
        assert_eq!(kc, ks, "both ends derive the same stream keys");
        assert_ne!(kc.media_secret, session.media_secret, "not the session key");
        assert_ne!(kc.media_secret[..], kc.nonce[..]);
        assert!(
            seen.insert(kc.media_secret),
            "stream {stream_id} reused another stream's secret"
        );
    }

    // Stream 0 is the session itself and must not be derivable here.
    assert!(stream_session_keys(&client, 0).is_err());
    assert!(stream_session_keys(&client, 4).is_err());
}

#[test]
fn pairing_runs_over_a_connection_between_strangers() {
    let (a, b) = (Device::new(), Device::new());
    let (client, server) = connect(
        &a,
        PeerVerification::AnyKeyForPairing,
        &b,
        PeerVerification::AnyKeyForPairing,
    )
    .unwrap();
    let binding_a = pairing_channel_binding(&client).unwrap();
    let binding_b = pairing_channel_binding(&server).unwrap();
    assert_eq!(binding_a, binding_b);

    let (mut initiator, commit) =
        PairingSession::initiate(&a.identity, "Mac mini", binding_a).unwrap();
    let (mut responder, response) =
        PairingSession::respond(&b.identity, "Windows PC", binding_b, commit).unwrap();
    let reveal = initiator.handle(&a.identity, response).unwrap().unwrap();
    responder.handle(&b.identity, reveal).unwrap();
    assert_eq!(initiator.confirmation(), responder.confirmation());

    // The key that signed the TLS handshake is the key pairing recorded.
    let confirm_a = initiator.accept(&a.identity).unwrap();
    responder.handle(&b.identity, confirm_a).unwrap();
    let confirm_b = responder.accept(&b.identity).unwrap();
    initiator.handle(&a.identity, confirm_b).unwrap();
    assert_eq!(
        responder.paired_peer().unwrap().public_key,
        peer_public_key(server.peer_certificates()).unwrap()
    );
    assert_eq!(
        initiator.paired_peer().unwrap().public_key,
        peer_public_key(client.peer_certificates()).unwrap()
    );
}

#[test]
fn a_relay_between_two_connections_cannot_pair_two_devices() {
    let (a, b, mallory) = (Device::new(), Device::new(), Device::new());
    let any = || PeerVerification::AnyKeyForPairing;
    // A talks to Mallory, Mallory talks to B: two TLS connections.
    let (a_to_m, _m_from_a) = connect(&a, any(), &mallory, any()).unwrap();
    let (_m_to_b, b_from_m) = connect(&mallory, any(), &b, any()).unwrap();
    let binding_a = pairing_channel_binding(&a_to_m).unwrap();
    let binding_b = pairing_channel_binding(&b_from_m).unwrap();
    assert_ne!(binding_a, binding_b);

    // Mallory forwards the messages unchanged.
    let (mut initiator, commit) =
        PairingSession::initiate(&a.identity, "Mac mini", binding_a).unwrap();
    let (mut responder, response) =
        PairingSession::respond(&b.identity, "Windows PC", binding_b, commit).unwrap();
    let reveal = initiator.handle(&a.identity, response).unwrap().unwrap();
    responder.handle(&b.identity, reveal).unwrap();
    assert_ne!(
        initiator.confirmation().unwrap().emblem_seed,
        responder.confirmation().unwrap().emblem_seed
    );
    let confirm = initiator.accept(&a.identity).unwrap();
    assert_eq!(
        responder.handle(&b.identity, confirm).unwrap_err(),
        PairingError::BadSignature
    );
    let _: Option<Message> = None;
}

#[test]
fn exporter_keys_work_with_the_transport_ciphers() {
    use oyna_transport::crypto::MediaCipher;
    use oyna_transport::packet::{HEADER_SIZE, PacketFlags, PacketHeader, PacketType};

    let (a, b) = (Device::new(), Device::new());
    let peers = |k: &Device| trusted(&Keys::trusting(&[k.key()]));
    let (client, server) = connect(&a, peers(&b), &b, peers(&a)).unwrap();
    let (other_client, _) = connect(&a, peers(&b), &b, peers(&a)).unwrap();

    let header = PacketHeader {
        packet_type: PacketType::Video,
        flags: PacketFlags::KEYFRAME,
        session_id: 7,
        sequence: 3,
        frame_id: 9,
        pts_us: 1234,
        frame_size: 5,
        fragment_index: 0,
        fragment_count: 1,
        fec_group_id: 0,
        fec_index: 0,
        fec_data_count: 1,
        fec_parity_count: 0,
        payload_len: 5,
        frame_checksum: 42,
    };
    let mut bytes = [0u8; HEADER_SIZE];
    header.write_into(&mut bytes).unwrap();
    let mut datagram = bytes.to_vec();
    datagram.extend_from_slice(b"hello");

    let cipher = |c: &ClientConnection| {
        let keys = session_keys(c).unwrap();
        MediaCipher::from_session(&keys.media_secret, &keys.nonce).unwrap()
    };
    let host_keys = session_keys(&server).unwrap();
    let host = MediaCipher::from_session(&host_keys.media_secret, &host_keys.nonce).unwrap();
    let viewer = cipher(&client);

    let sealed = host.seal(7, 1, &datagram).unwrap();
    let (counter, plain) = viewer.open(7, &sealed).unwrap();
    assert_eq!(counter, 1);
    assert_eq!(plain, datagram);

    // A cipher from another connection of the same two devices cannot open it.
    assert!(cipher(&other_client).open(7, &sealed).is_err());
}

// ---- certificate parsing ----

#[test]
fn the_key_read_from_a_certificate_is_the_identity_key() {
    let d = Device::new();
    assert_eq!(
        der::ed25519_public_key(d.identity.certificate_der()),
        Some(d.key())
    );
}

#[test]
fn a_key_hidden_in_an_extension_is_not_mistaken_for_the_subject_key() {
    use rcgen::{CertificateParams, CustomExtension, KeyPair, PKCS_ED25519};

    let victim = Device::new();
    let attacker_key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
    // An extension that looks exactly like the victim's SubjectPublicKeyInfo.
    let mut fake_spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    fake_spki.extend_from_slice(&victim.key());
    let mut params = CertificateParams::new(vec!["attacker".to_owned()]).unwrap();
    params
        .custom_extensions
        .push(CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 4, 1, 55555, 1],
            fake_spki,
        ));
    let cert = params.self_signed(&attacker_key).unwrap();

    let read = der::ed25519_public_key(cert.der()).unwrap();
    assert_ne!(read, victim.key());
    assert_eq!(read.as_slice(), attacker_key.public_key_raw());
}

#[test]
fn certificates_of_other_key_types_and_garbage_are_refused() {
    let ecdsa = rcgen::generate_simple_self_signed(vec!["x".to_owned()]).unwrap();
    assert_eq!(der::ed25519_public_key(ecdsa.cert.der()), None);

    let good = Device::new().identity.certificate_der().to_vec();
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(der::ed25519_public_key(&trailing), None);
    assert_eq!(der::ed25519_public_key(&good[..good.len() - 1]), None);
    assert_eq!(der::ed25519_public_key(&[]), None);
    assert_eq!(der::ed25519_public_key(&[0x30, 0x80, 0x00, 0x00]), None);
    assert_eq!(der::ed25519_public_key(&good[..40]), None);
}

#[test]
fn only_a_single_certificate_counts_as_a_peer_identity() {
    let d = Device::new();
    let cert = CertificateDer::from(d.identity.certificate_der().to_vec());
    assert_eq!(
        peer_public_key(Some(std::slice::from_ref(&cert))),
        Some(d.key())
    );
    assert_eq!(peer_public_key(Some(&[cert.clone(), cert])), None);
    assert_eq!(peer_public_key(None), None);
}

// ---- the sans-IO session used by the native apps ----

/// Moves handshake bytes until neither side has anything left. The server
/// must already have consumed the ClientHello.
fn pump_handshake(
    client: &mut StreamSession,
    server: &mut StreamSession,
) -> Result<(), SessionError> {
    let mut to_client = server.take_outgoing()?;
    let mut to_server = Vec::new();
    for _ in 0..20 {
        if !to_client.is_empty() {
            to_server = client.receive(&to_client)?;
            to_client.clear();
        }
        if !to_server.is_empty() {
            to_client = server.receive(&to_server)?;
            to_server.clear();
        }
        if to_client.is_empty() && to_server.is_empty() {
            return Ok(());
        }
    }
    Ok(())
}

#[test]
fn stream_sessions_carry_plaintext_and_exporter_keys() {
    let (a, b) = (Device::new(), Device::new());
    let mut client =
        StreamSession::client(&a.identity, PeerVerification::AnyKeyForPairing, false).unwrap();
    let hello = client.take_outgoing().unwrap();
    let mut server = StreamSession::server(&b.identity, Keys::trusting(&[a.key()]), &hello)
        .unwrap()
        .unwrap();
    assert_eq!(client.role(), SessionRole::Client);
    assert_eq!(server.role(), SessionRole::Server);
    assert!(!server.is_pairing());

    pump_handshake(&mut client, &mut server).unwrap();
    assert!(!client.is_handshaking() && !server.is_handshaking());
    assert_eq!(client.peer_public_key(), Some(b.key()));
    assert_eq!(server.peer_public_key(), Some(a.key()));
    assert_eq!(
        client.session_keys().unwrap(),
        server.session_keys().unwrap()
    );
    assert_eq!(
        client.pairing_binding().unwrap(),
        server.pairing_binding().unwrap()
    );

    let record = client.send(b"ping").unwrap();
    assert_eq!(server.receive(&record).unwrap(), Vec::<u8>::new());
    assert_eq!(server.read(16), b"ping");

    let record = server.send(b"pong").unwrap();
    assert_eq!(client.receive(&record).unwrap(), Vec::<u8>::new());
    assert_eq!(client.read(16), b"pong");

    // A socket read is larger than rustls's deframer buffer: feeding it whole
    // must still decode, not fail with "message buffer full".
    let large = vec![0x5au8; 64 * 1024];
    let record = client.send(&large).unwrap();
    assert_eq!(server.receive(&record).unwrap(), Vec::<u8>::new());
    let mut received = Vec::new();
    loop {
        let chunk = server.read(16 * 1024);
        if chunk.is_empty() {
            break;
        }
        received.extend_from_slice(&chunk);
    }
    assert_eq!(received, large);
}

#[test]
fn stream_server_waits_for_a_complete_client_hello() {
    let (a, b) = (Device::new(), Device::new());
    let mut client =
        StreamSession::client(&a.identity, PeerVerification::AnyKeyForPairing, false).unwrap();
    let hello = client.take_outgoing().unwrap();
    assert!(
        StreamSession::server(&b.identity, Keys::trusting(&[a.key()]), &hello[..3])
            .unwrap()
            .is_none()
    );
}

#[test]
fn stream_pairing_uses_the_pairing_server_name() {
    let (a, b) = (Device::new(), Device::new());
    let mut client =
        StreamSession::client(&a.identity, PeerVerification::AnyKeyForPairing, true).unwrap();
    let hello = client.take_outgoing().unwrap();
    let mut server = StreamSession::server(&b.identity, Keys::trusting(&[]), &hello)
        .unwrap()
        .unwrap();
    assert!(server.is_pairing());

    pump_handshake(&mut client, &mut server).unwrap();
    assert!(!client.is_handshaking() && !server.is_handshaking());
    assert_eq!(
        client.pairing_binding().unwrap(),
        server.pairing_binding().unwrap()
    );
}

#[test]
fn stream_session_refuses_an_untrusted_peer_not_on_the_pairing_name() {
    let (a, b) = (Device::new(), Device::new());
    let mut client =
        StreamSession::client(&a.identity, PeerVerification::AnyKeyForPairing, false).unwrap();
    let hello = client.take_outgoing().unwrap();
    let mut server = StreamSession::server(&b.identity, Keys::trusting(&[]), &hello)
        .unwrap()
        .unwrap();
    assert!(
        pump_handshake(&mut client, &mut server).is_err()
            || client.is_handshaking()
            || server.is_handshaking()
    );
}
