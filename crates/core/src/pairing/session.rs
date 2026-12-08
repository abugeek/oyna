//! The pairing state machine for one exchange.

use ring::agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral};
use ring::rand::{SecureRandom, SystemRandom};

use super::PairingError;
use super::derive::{
    Confirmation, PartyRef, commitment, confirm_message, confirmation, equal, transcript_hash,
};
use super::message::{Message, PairingTier, validate_name};
use super::scan::{
    KEY_TAG_LEN, OFFER_ID_LEN, SCAN_PROOF_LEN, ScanPayload, ScanSecret, compute_scan_proof,
    verify_key_tag, verify_scan_proof,
};
use crate::identity::{DeviceId, Identity, PUBLIC_KEY_LEN, verify};
use crate::trust::Platform;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Initiator,
    Responder,
}

/// How the person confirms on this device.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Both screens show the code; the person taps Yes.
    Compare,
    /// This screen shows the code and the person types it on the other device.
    Show,
    /// The person typed the code shown on the other device.
    Type,
    /// Scanned via camera QR code.
    Scan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    AwaitResponse,
    AwaitReveal,
    AwaitScanProof,
    Confirming,
    Done,
    Failed,
}

struct PartyData {
    public_key: [u8; PUBLIC_KEY_LEN],
    ephemeral: [u8; 32],
    name: String,
}

impl PartyData {
    fn as_ref(&self) -> PartyRef<'_> {
        PartyRef {
            public_key: &self.public_key,
            ephemeral: &self.ephemeral,
            name: &self.name,
        }
    }
}

/// The device that was paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedPeer {
    pub public_key: [u8; PUBLIC_KEY_LEN],
    pub device_id: DeviceId,
    pub name: String,
    /// The peer's operating system, as announced in the pairing messages.
    pub platform: Platform,
}

/// One pairing exchange, from either side.
// The flags are independent facts about the exchange (who accepted, who
// confirmed, which tier each person chose), not a hidden state machine.
pub struct PairingSession {
    role: Role,
    step: Step,
    mode: Mode,
    own: PartyData,
    own_nonce: [u8; 32],
    peer: Option<PartyData>,
    peer_platform: Option<Platform>,
    peer_nonce: Option<[u8; 32]>,
    peer_commitment: [u8; 32],
    channel_binding: [u8; 32],
    ephemeral_private: Option<EphemeralPrivateKey>,
    shared_secret: Option<[u8; 32]>,
    transcript: Option<[u8; 32]>,
    confirmation: Option<Confirmation>,
    local_accepted: bool,
    peer_confirmed: bool,
    /// This side's person's chosen tier (`Once`, `Saved`, or `Mine`).
    local_tier: Option<PairingTier>,
    /// The peer's signed confirm tier.
    peer_tier: Option<PairingTier>,
    offer_id: Option<[u8; OFFER_ID_LEN]>,
    scan_secret: Option<ScanSecret>,
    expected_key_tag: Option<[u8; KEY_TAG_LEN]>,
    scan_proof: Option<[u8; SCAN_PROOF_LEN]>,
    received_scan_proof: Option<[u8; SCAN_PROOF_LEN]>,
    scan_verified: bool,
}

impl std::fmt::Debug for PairingSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingSession")
            .field("initiator", &(self.role == Role::Initiator))
            .finish_non_exhaustive()
    }
}

fn random<const N: usize>() -> Result<[u8; N], PairingError> {
    let mut out = [0u8; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| PairingError::Crypto)?;
    Ok(out)
}

fn new_ephemeral() -> Result<(EphemeralPrivateKey, [u8; 32]), PairingError> {
    let private = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new())
        .map_err(|_| PairingError::Crypto)?;
    let public = private
        .compute_public_key()
        .map_err(|_| PairingError::Crypto)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(public.as_ref());
    Ok((private, out))
}

fn agree(private: EphemeralPrivateKey, peer: &[u8; 32]) -> Result<[u8; 32], PairingError> {
    // ring refuses low-order peer points (an all-zero shared secret).
    agree_ephemeral(private, &UnparsedPublicKey::new(&X25519, peer), |secret| {
        let mut out = [0u8; 32];
        out.copy_from_slice(secret);
        out
    })
    .map_err(|_| PairingError::InvalidKey)
}

impl PairingSession {
    /// Starts an exchange as the device that connected. Returns the session
    /// and the `Commit` to send.
    ///
    /// `channel_binding` is the TLS exporter value of the connection, taken
    /// with [`EXPORTER_LABEL`](super::EXPORTER_LABEL).
    pub fn initiate(
        identity: &Identity,
        name: &str,
        channel_binding: [u8; 32],
    ) -> Result<(Self, Message), PairingError> {
        Self::initiate_with_platform(identity, name, Platform::Unknown, channel_binding)
    }

    /// Like [`initiate`](Self::initiate), announcing this device's platform.
    pub fn initiate_with_platform(
        identity: &Identity,
        name: &str,
        platform: Platform,
        channel_binding: [u8; 32],
    ) -> Result<(Self, Message), PairingError> {
        validate_name(name)?;
        let (private, ephemeral) = new_ephemeral()?;
        let nonce = random::<32>()?;
        let own = PartyData {
            public_key: public_key_of(identity),
            ephemeral,
            name: name.to_owned(),
        };
        let commit = Message::Commit {
            public_key: own.public_key,
            ephemeral,
            name: own.name.clone(),
            platform: platform.as_u8(),
            commitment: commitment(&own.as_ref(), &nonce),
            offer_id: None,
        };
        let session = Self {
            role: Role::Initiator,
            step: Step::AwaitResponse,
            mode: Mode::Compare,
            own,
            own_nonce: nonce,
            peer: None,
            peer_platform: None,
            peer_nonce: None,
            peer_commitment: [0; 32],
            channel_binding,
            ephemeral_private: Some(private),
            shared_secret: None,
            transcript: None,
            confirmation: None,
            local_accepted: false,
            peer_confirmed: false,
            local_tier: None,
            peer_tier: None,
            offer_id: None,
            scan_secret: None,
            expected_key_tag: None,
            scan_proof: None,
            received_scan_proof: None,
            scan_verified: false,
        };
        Ok((session, commit))
    }

    /// Starts an exchange via scan to pair. The phone scanned a QR code carrying `payload`.
    pub fn initiate_scan(
        identity: &Identity,
        name: &str,
        channel_binding: [u8; 32],
        payload: ScanPayload,
    ) -> Result<(Self, Message), PairingError> {
        Self::initiate_scan_with_platform(
            identity,
            name,
            Platform::Unknown,
            channel_binding,
            payload,
        )
    }

    /// Like [`initiate_scan`](Self::initiate_scan), announcing this device's platform.
    pub fn initiate_scan_with_platform(
        identity: &Identity,
        name: &str,
        platform: Platform,
        channel_binding: [u8; 32],
        payload: ScanPayload,
    ) -> Result<(Self, Message), PairingError> {
        validate_name(name)?;
        let (private, ephemeral) = new_ephemeral()?;
        let nonce = random::<32>()?;
        let own = PartyData {
            public_key: public_key_of(identity),
            ephemeral,
            name: name.to_owned(),
        };
        let commit = Message::Commit {
            public_key: own.public_key,
            ephemeral,
            name: own.name.clone(),
            platform: platform.as_u8(),
            commitment: commitment(&own.as_ref(), &nonce),
            offer_id: Some(payload.offer_id),
        };
        let session = Self {
            role: Role::Initiator,
            step: Step::AwaitResponse,
            mode: Mode::Scan,
            own,
            own_nonce: nonce,
            peer: None,
            peer_platform: None,
            peer_nonce: None,
            peer_commitment: [0; 32],
            channel_binding,
            ephemeral_private: Some(private),
            shared_secret: None,
            transcript: None,
            confirmation: None,
            local_accepted: false,
            peer_confirmed: false,
            local_tier: None,
            peer_tier: None,
            offer_id: Some(payload.offer_id),
            scan_secret: Some(payload.secret),
            expected_key_tag: Some(payload.key_tag),
            scan_proof: None,
            received_scan_proof: None,
            scan_verified: false,
        };
        Ok((session, commit))
    }

    /// Starts an exchange as the device that was connected to, from the
    /// initiator's `Commit`. Returns the session and the `Response` to send.
    pub fn respond(
        identity: &Identity,
        name: &str,
        channel_binding: [u8; 32],
        commit: Message,
    ) -> Result<(Self, Message), PairingError> {
        Self::respond_with_platform(identity, name, Platform::Unknown, channel_binding, commit)
    }

    /// Like [`respond`](Self::respond), announcing this device's platform.
    pub fn respond_with_platform(
        identity: &Identity,
        name: &str,
        platform: Platform,
        channel_binding: [u8; 32],
        commit: Message,
    ) -> Result<(Self, Message), PairingError> {
        validate_name(name)?;
        let Message::Commit {
            public_key,
            ephemeral,
            name: peer_name,
            platform: peer_platform,
            commitment: peer_commitment,
            offer_id,
        } = commit
        else {
            return Err(PairingError::UnexpectedMessage);
        };
        validate_name(&peer_name)?;
        let own_key = public_key_of(identity);
        if public_key == own_key {
            return Err(PairingError::SelfPairing);
        }
        let (private, own_ephemeral) = new_ephemeral()?;
        let shared_secret = agree(private, &ephemeral)?;
        let nonce = random::<32>()?;
        let own = PartyData {
            public_key: own_key,
            ephemeral: own_ephemeral,
            name: name.to_owned(),
        };
        let response = Message::Response {
            public_key: own.public_key,
            ephemeral: own_ephemeral,
            name: own.name.clone(),
            platform: platform.as_u8(),
            nonce,
        };
        let mode = if offer_id.is_some() {
            Mode::Scan
        } else {
            Mode::Compare
        };
        let session = Self {
            role: Role::Responder,
            step: Step::AwaitReveal,
            mode,
            own,
            own_nonce: nonce,
            peer: Some(PartyData {
                public_key,
                ephemeral,
                name: peer_name,
            }),
            peer_platform: Some(Platform::from_u8(peer_platform)),
            peer_nonce: None,
            peer_commitment,
            channel_binding,
            ephemeral_private: None,
            shared_secret: Some(shared_secret),
            transcript: None,
            confirmation: None,
            local_accepted: false,
            peer_confirmed: false,
            local_tier: None,
            peer_tier: None,
            offer_id,
            scan_secret: None,
            expected_key_tag: None,
            scan_proof: None,
            received_scan_proof: None,
            scan_verified: false,
        };
        Ok((session, response))
    }

    /// Feeds in a message from the peer. Returns a message to send back, if
    /// any. After an error the session is closed; send [`reject`](Self::reject)
    /// if the peer should be told.
    pub fn handle(
        &mut self,
        identity: &Identity,
        message: Message,
    ) -> Result<Option<Message>, PairingError> {
        if matches!(self.step, Step::Done | Step::Failed) {
            return Err(PairingError::Closed);
        }
        let result = self.handle_inner(identity, message);
        if result.is_err() {
            self.step = Step::Failed;
        }
        result
    }

    fn handle_inner(
        &mut self,
        identity: &Identity,
        message: Message,
    ) -> Result<Option<Message>, PairingError> {
        match (self.step, message) {
            (_, Message::Reject) => Err(PairingError::PeerRejected),
            (
                Step::AwaitResponse,
                Message::Response {
                    public_key,
                    ephemeral,
                    name,
                    platform,
                    nonce,
                },
            ) => {
                validate_name(&name)?;
                if public_key == self.own.public_key {
                    return Err(PairingError::SelfPairing);
                }
                if self.mode == Mode::Scan {
                    let secret = self.scan_secret.as_ref().ok_or(PairingError::NotReady)?;
                    let expected_tag = self
                        .expected_key_tag
                        .as_ref()
                        .ok_or(PairingError::NotReady)?;
                    if !verify_key_tag(&secret.0, &public_key, expected_tag) {
                        return Err(PairingError::KeyTagMismatch);
                    }
                }
                let private = self
                    .ephemeral_private
                    .take()
                    .ok_or(PairingError::NotReady)?;
                self.shared_secret = Some(agree(private, &ephemeral)?);
                self.peer = Some(PartyData {
                    public_key,
                    ephemeral,
                    name,
                });
                self.peer_platform = Some(Platform::from_u8(platform));
                self.peer_nonce = Some(nonce);
                self.derive()?;
                if self.mode == Mode::Scan {
                    let transcript = self.transcript.ok_or(PairingError::NotReady)?;
                    let secret = self.scan_secret.as_ref().ok_or(PairingError::NotReady)?;
                    let proof = compute_scan_proof(&transcript, &secret.0)?;
                    self.scan_proof = Some(proof);
                    let tier = self.local_tier.unwrap_or(PairingTier::Saved);
                    self.local_tier = Some(tier);
                    let _ = self.accept_locally(identity, tier)?;
                }
                Ok(Some(Message::Reveal {
                    nonce: self.own_nonce,
                }))
            }
            (Step::AwaitReveal, Message::Reveal { nonce }) => {
                let peer = self.peer.as_ref().ok_or(PairingError::NotReady)?;
                let expected = commitment(&peer.as_ref(), &nonce);
                if !equal(&expected, &self.peer_commitment) {
                    return Err(PairingError::CommitmentMismatch);
                }
                self.peer_nonce = Some(nonce);
                self.derive()?;
                if self.mode == Mode::Scan {
                    self.step = Step::AwaitScanProof;
                }
                Ok(None)
            }
            (Step::AwaitScanProof, Message::ScanProof { mac }) => {
                self.received_scan_proof = Some(mac);
                Ok(None)
            }
            (Step::Confirming, Message::Confirm { signature, tier }) => {
                let transcript = self.transcript.ok_or(PairingError::NotReady)?;
                let peer = self.peer.as_ref().ok_or(PairingError::NotReady)?;
                // The peer signs as the opposite role to ours.
                let signed = confirm_message(self.role == Role::Responder, &transcript, tier);
                if !verify(&peer.public_key, &signed, &signature) {
                    return Err(PairingError::BadSignature);
                }
                self.peer_confirmed = true;
                self.peer_tier = Some(tier);
                let reply = if self.mode == Mode::Show && !self.local_accepted {
                    let local_tier = self.local_tier.unwrap_or(PairingTier::Saved);
                    self.local_tier = Some(local_tier);
                    Some(self.accept_locally(identity, local_tier)?)
                } else if self.mode == Mode::Scan
                    && self.role == Role::Initiator
                    && self.local_accepted
                {
                    let local_tier = self.local_tier.unwrap_or(PairingTier::Saved);
                    let own_signed = confirm_message(true, &transcript, local_tier);
                    Some(Message::Confirm {
                        signature: identity.sign(&own_signed),
                        tier: local_tier,
                    })
                } else {
                    None
                };
                self.finish_if_ready();
                Ok(reply)
            }
            _ => Err(PairingError::UnexpectedMessage),
        }
    }

    fn derive(&mut self) -> Result<(), PairingError> {
        let peer = self.peer.as_ref().ok_or(PairingError::NotReady)?;
        let peer_nonce = self.peer_nonce.ok_or(PairingError::NotReady)?;
        let shared = self.shared_secret.ok_or(PairingError::NotReady)?;
        let (initiator, responder, initiator_nonce, responder_nonce) = match self.role {
            Role::Initiator => (self.own.as_ref(), peer.as_ref(), self.own_nonce, peer_nonce),
            Role::Responder => (peer.as_ref(), self.own.as_ref(), peer_nonce, self.own_nonce),
        };
        let transcript = transcript_hash(
            &self.channel_binding,
            &initiator,
            &responder,
            &initiator_nonce,
            &responder_nonce,
        );
        let shown = confirmation(&transcript, &shared)?;
        self.transcript = Some(transcript);
        self.confirmation = Some(shown);
        self.shared_secret = None;
        self.step = Step::Confirming;
        Ok(())
    }

    /// The code and emblem to show, once the exchange has reached that point.
    #[must_use]
    pub fn confirmation(&self) -> Option<&Confirmation> {
        match self.step {
            Step::Confirming | Step::Done => self.confirmation.as_ref(),
            _ => None,
        }
    }

    /// The person accepted on the compare screen with `tier`. Returns the
    /// `Confirm` to send.
    pub fn accept(
        &mut self,
        identity: &Identity,
        tier: PairingTier,
    ) -> Result<Message, PairingError> {
        self.ensure_undecided()?;
        self.local_tier = Some(tier);
        let message = self.accept_locally(identity, tier)?;
        self.finish_if_ready();
        Ok(message)
    }

    /// Sets the local tier choice for flows that confirm automatically
    /// (`show_only`, `enter_code`, or `initiate_scan`). Defaults to
    /// [`PairingTier::Saved`] when unset.
    pub fn set_local_tier(&mut self, tier: PairingTier) {
        self.local_tier = Some(tier);
    }

    /// The resolved pairing tier once both people have confirmed:
    /// `min(local_tier, peer_tier)`.
    #[must_use]
    pub fn tier(&self) -> Option<PairingTier> {
        match (self.local_tier, self.peer_tier) {
            (Some(local), Some(peer)) => Some(local.min(peer)),
            _ => None,
        }
    }

    /// This side's chosen pairing tier, if already selected.
    #[must_use]
    pub fn local_tier(&self) -> Option<PairingTier> {
        self.local_tier
    }

    /// The peer's signed pairing tier, once its `Confirm` has verified.
    #[must_use]
    pub fn peer_tier(&self) -> Option<PairingTier> {
        self.peer_tier
    }

    /// This screen only shows the code; the person types it on the other
    /// device. Our `Confirm` is sent automatically once the peer's valid
    /// `Confirm` arrives, which only happens after it matched the typed code.
    /// Returns the `Confirm` right away if the peer's already arrived.
    pub fn show_only(&mut self, identity: &Identity) -> Result<Option<Message>, PairingError> {
        self.ensure_undecided()?;
        self.mode = Mode::Show;
        let tier = self.local_tier.unwrap_or(PairingTier::Saved);
        self.local_tier = Some(tier);
        if !self.peer_confirmed {
            return Ok(None);
        }
        let message = self.accept_locally(identity, tier)?;
        self.finish_if_ready();
        Ok(Some(message))
    }

    /// The person typed the code shown on the other device. A wrong code closes
    /// the session and counts as a rejection; tell the peer with
    /// [`reject`](Self::reject).
    pub fn enter_code(
        &mut self,
        identity: &Identity,
        digits: &str,
    ) -> Result<Message, PairingError> {
        self.ensure_undecided()?;
        let expected = self
            .confirmation
            .as_ref()
            .ok_or(PairingError::NotReady)?
            .digits
            .clone();
        if !equal(expected.as_bytes(), digits.trim().as_bytes()) {
            self.step = Step::Failed;
            return Err(PairingError::WrongCode);
        }
        self.mode = Mode::Type;
        let tier = self.local_tier.unwrap_or(PairingTier::Saved);
        self.local_tier = Some(tier);
        let message = self.accept_locally(identity, tier)?;
        self.finish_if_ready();
        Ok(message)
    }

    /// The person said no (or the codes differ). Closes the session and returns
    /// the `Reject` to send.
    pub fn reject(&mut self) -> Message {
        self.step = Step::Failed;
        Message::Reject
    }

    /// The name the peer announced. It is unauthenticated until the exchange
    /// completes, so show it next to the code, never instead of it.
    #[must_use]
    pub fn peer_name(&self) -> Option<&str> {
        self.peer.as_ref().map(|peer| peer.name.as_str())
    }

    /// The paired device, once both people have accepted.
    #[must_use]
    pub fn paired_peer(&self) -> Option<PairedPeer> {
        if self.step != Step::Done {
            return None;
        }
        let peer = self.peer.as_ref()?;
        Some(PairedPeer {
            public_key: peer.public_key,
            device_id: DeviceId::from_public_key(&peer.public_key),
            name: peer.name.clone(),
            platform: self.peer_platform.unwrap_or(Platform::Unknown),
        })
    }

    /// The peer's platform, once its commit/response has arrived.
    #[must_use]
    pub fn peer_platform(&self) -> Option<Platform> {
        self.peer_platform
    }

    /// Verifies the received scan proof on the host with the offer's secret.
    pub fn verify_scan_proof(&mut self, secret: &[u8; 32]) -> Result<(), PairingError> {
        if self.step != Step::AwaitScanProof {
            return Err(PairingError::NotReady);
        }
        let mac = self.received_scan_proof.ok_or(PairingError::NotReady)?;
        let transcript = self.transcript.ok_or(PairingError::NotReady)?;
        if !verify_scan_proof(&transcript, secret, &mac) {
            self.step = Step::Failed;
            return Err(PairingError::WrongProof);
        }
        self.scan_verified = true;
        self.step = Step::Confirming;
        Ok(())
    }

    /// The offer id sent by the scanner, if this is a scan pairing.
    #[must_use]
    pub fn offer_id(&self) -> Option<[u8; OFFER_ID_LEN]> {
        self.offer_id
    }

    /// The scan proof message to send, if this is a scanner that derived the proof.
    #[must_use]
    pub fn scan_proof_message(&self) -> Option<Message> {
        self.scan_proof.map(|mac| Message::ScanProof { mac })
    }

    /// The received scan proof MAC waiting to be verified on the host.
    #[must_use]
    pub fn received_scan_proof(&self) -> Option<[u8; SCAN_PROOF_LEN]> {
        self.received_scan_proof
    }

    /// The session transcript hash once derived.
    #[must_use]
    pub fn transcript(&self) -> Option<[u8; 32]> {
        self.transcript
    }

    /// Whether this session is in scan-to-pair mode.
    #[must_use]
    pub fn is_scan_mode(&self) -> bool {
        self.mode == Mode::Scan
    }

    fn ensure_undecided(&self) -> Result<(), PairingError> {
        match self.step {
            Step::Confirming
                if !self.local_accepted
                    && (self.mode == Mode::Compare
                        || (self.mode == Mode::Scan && self.scan_verified)) =>
            {
                Ok(())
            }
            Step::Done | Step::Failed => Err(PairingError::Closed),
            _ => Err(PairingError::NotReady),
        }
    }

    fn accept_locally(
        &mut self,
        identity: &Identity,
        tier: PairingTier,
    ) -> Result<Message, PairingError> {
        if public_key_of(identity) != self.own.public_key {
            return Err(PairingError::InvalidKey);
        }
        let transcript = self.transcript.ok_or(PairingError::NotReady)?;
        let signed = confirm_message(self.role == Role::Initiator, &transcript, tier);
        self.local_accepted = true;
        Ok(Message::Confirm {
            signature: identity.sign(&signed),
            tier,
        })
    }

    fn finish_if_ready(&mut self) {
        if self.local_accepted && self.peer_confirmed && self.step == Step::Confirming {
            self.step = Step::Done;
        }
    }
}

fn public_key_of(identity: &Identity) -> [u8; PUBLIC_KEY_LEN] {
    let mut out = [0u8; PUBLIC_KEY_LEN];
    out.copy_from_slice(identity.public_key());
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::testing::MemoryKeyStore;

    struct Device {
        identity: Identity,
        _dir: tempfile::TempDir,
    }

    fn device() -> Device {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap();
        Device {
            identity,
            _dir: dir,
        }
    }

    /// Passes a message through its wire encoding, as the transport would.
    fn wire(message: &Message) -> Message {
        Message::decode(&message.encode()).unwrap()
    }

    /// Runs commit, response and reveal; both sides end in `Confirming`.
    fn exchange(
        a: &Device,
        b: &Device,
        channel_a: [u8; 32],
        channel_b: [u8; 32],
    ) -> (PairingSession, PairingSession) {
        let (mut initiator, commit) =
            PairingSession::initiate(&a.identity, "Mac mini", channel_a).unwrap();
        let (mut responder, response) =
            PairingSession::respond(&b.identity, "Windows PC", channel_b, wire(&commit)).unwrap();
        let reveal = initiator
            .handle(&a.identity, wire(&response))
            .unwrap()
            .unwrap();
        assert!(
            responder
                .handle(&b.identity, wire(&reveal))
                .unwrap()
                .is_none()
        );
        (initiator, responder)
    }

    const CHANNEL: [u8; 32] = [7; 32];

    #[test]
    fn both_sides_show_the_same_code_and_emblem() {
        let (a, b) = (device(), device());
        let (initiator, responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        let shown = initiator.confirmation().unwrap();
        assert_eq!(shown, responder.confirmation().unwrap());
        assert_eq!(shown.digits.len(), 6);
        assert!(shown.digits.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn compare_flow_pairs_both_devices() {
        let (a, b) = (device(), device());
        let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);

        let confirm_a = initiator.accept(&a.identity, PairingTier::Mine).unwrap();
        assert!(initiator.paired_peer().is_none());
        assert_eq!(initiator.local_tier(), Some(PairingTier::Mine));
        assert_eq!(initiator.tier(), None);
        assert!(
            responder
                .handle(&b.identity, wire(&confirm_a))
                .unwrap()
                .is_none()
        );
        assert!(
            responder.paired_peer().is_none(),
            "own person has not accepted"
        );
        assert_eq!(responder.peer_tier(), Some(PairingTier::Mine));

        let confirm_b = responder.accept(&b.identity, PairingTier::Mine).unwrap();
        assert!(responder.paired_peer().is_some());
        initiator.handle(&a.identity, wire(&confirm_b)).unwrap();

        assert_eq!(initiator.tier(), Some(PairingTier::Mine));
        assert_eq!(responder.tier(), Some(PairingTier::Mine));
        let seen_by_a = initiator.paired_peer().unwrap();
        assert_eq!(seen_by_a.public_key.as_slice(), b.identity.public_key());
        assert_eq!(seen_by_a.device_id, b.identity.device_id());
        assert_eq!(seen_by_a.name, "Windows PC");
        let seen_by_b = responder.paired_peer().unwrap();
        assert_eq!(seen_by_b.public_key.as_slice(), a.identity.public_key());
        assert_eq!(seen_by_b.name, "Mac mini");
    }

    #[test]
    fn tier_resolution_takes_minimum_across_every_pair() {
        let tiers = [PairingTier::Once, PairingTier::Saved, PairingTier::Mine];
        for local in tiers {
            for peer in tiers {
                let expected = local.min(peer);
                let (a, b) = (device(), device());
                let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
                let confirm_a = initiator.accept(&a.identity, local).unwrap();
                responder.handle(&b.identity, wire(&confirm_a)).unwrap();
                let confirm_b = responder.accept(&b.identity, peer).unwrap();
                initiator.handle(&a.identity, wire(&confirm_b)).unwrap();

                assert!(initiator.paired_peer().is_some());
                assert!(responder.paired_peer().is_some());
                assert_eq!(initiator.local_tier(), Some(local));
                assert_eq!(initiator.peer_tier(), Some(peer));
                assert_eq!(initiator.tier(), Some(expected), "{local:?} vs {peer:?}");
                assert_eq!(responder.tier(), Some(expected), "{local:?} vs {peer:?}");
            }
        }
    }

    #[test]
    fn the_tier_choice_cannot_be_altered_in_transit() {
        let tiers = [PairingTier::Once, PairingTier::Saved, PairingTier::Mine];
        for sent in tiers {
            for tampered in tiers {
                if sent == tampered {
                    continue;
                }
                let (a, b) = (device(), device());
                let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
                let confirm = initiator.accept(&a.identity, sent).unwrap();
                let Message::Confirm { signature, tier } = confirm else {
                    panic!("expected a confirm");
                };
                assert_eq!(tier, sent);
                let flipped = Message::Confirm {
                    signature,
                    tier: tampered,
                };
                assert_eq!(
                    responder.handle(&b.identity, wire(&flipped)),
                    Err(PairingError::BadSignature)
                );
            }
        }
    }

    #[test]
    fn a_confirm_with_an_unknown_tier_or_v2_peer_is_refused() {
        let mut bytes = Message::Confirm {
            signature: [5; 64],
            tier: PairingTier::Saved,
        }
        .encode();
        for bad_tier in [0u8, 4, 255] {
            *bytes.last_mut().unwrap() = bad_tier;
            assert_eq!(
                Message::decode(&bytes),
                Err(PairingError::Malformed("confirm tier"))
            );
        }
        bytes.pop();
        assert_eq!(
            Message::decode(&bytes),
            Err(PairingError::Malformed("truncated"))
        );
        bytes.push(PairingTier::Saved as u8);
        bytes.push(1);
        assert_eq!(
            Message::decode(&bytes),
            Err(PairingError::Malformed("trailing bytes"))
        );

        let mut v2 = Message::Reveal { nonce: [5; 32] }.encode();
        v2[0] = 2;
        assert_eq!(
            Message::decode(&v2),
            Err(PairingError::Malformed("update Oyna"))
        );
    }

    #[test]
    fn typed_flow_pairs_when_the_code_matches() {
        let (a, b) = (device(), device());
        let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        // The responder (a headless Mac) only shows; the initiator types.
        assert!(responder.show_only(&b.identity).unwrap().is_none());
        let digits = responder.confirmation().unwrap().digits.clone();

        let confirm_a = initiator
            .enter_code(&a.identity, &format!(" {digits} "))
            .unwrap();
        let confirm_b = responder
            .handle(&b.identity, wire(&confirm_a))
            .unwrap()
            .unwrap_or_else(|| unreachable!("show-only side confirms automatically"));
        initiator.handle(&a.identity, wire(&confirm_b)).unwrap();
        assert!(initiator.paired_peer().is_some());
        assert!(responder.paired_peer().is_some());
    }

    #[test]
    fn wrong_typed_code_closes_the_session() {
        let (a, b) = (device(), device());
        let (mut initiator, _responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        let right = initiator.confirmation().unwrap().digits.clone();
        let wrong = if right == "000000" {
            "000001"
        } else {
            "000000"
        };
        assert_eq!(
            initiator.enter_code(&a.identity, wrong).unwrap_err(),
            PairingError::WrongCode
        );
        assert_eq!(
            initiator.enter_code(&a.identity, &right).unwrap_err(),
            PairingError::Closed
        );
        assert!(initiator.paired_peer().is_none());
    }

    #[test]
    fn reveal_that_does_not_match_the_commitment_is_refused() {
        let (a, b) = (device(), device());
        let (mut initiator, commit) =
            PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        let (mut responder, response) =
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, commit).unwrap();
        initiator.handle(&a.identity, response).unwrap();
        let error = responder
            .handle(&b.identity, Message::Reveal { nonce: [9; 32] })
            .unwrap_err();
        assert_eq!(error, PairingError::CommitmentMismatch);
    }

    #[test]
    fn swapping_the_initiators_identity_key_breaks_the_commitment() {
        let (a, b, mallory) = (device(), device(), device());
        let (mut initiator, commit) =
            PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        let Message::Commit {
            ephemeral,
            name,
            commitment,
            ..
        } = commit
        else {
            unreachable!()
        };
        let forged = Message::Commit {
            public_key: public_key_of(&mallory.identity),
            ephemeral,
            name,
            platform: 0,
            commitment,
            offer_id: None,
        };
        let (mut responder, response) =
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, forged).unwrap();
        let reveal = initiator.handle(&a.identity, response).unwrap().unwrap();
        assert_eq!(
            responder.handle(&b.identity, reveal).unwrap_err(),
            PairingError::CommitmentMismatch
        );
    }

    #[test]
    fn swapping_the_responders_identity_key_gives_different_codes() {
        let (a, b, mallory) = (device(), device(), device());
        let (mut initiator, commit) =
            PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        let (mut responder, response) =
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, commit).unwrap();
        let Message::Response {
            ephemeral,
            name,
            nonce,
            ..
        } = response
        else {
            unreachable!()
        };
        let forged = Message::Response {
            public_key: public_key_of(&mallory.identity),
            ephemeral,
            name,
            platform: 0,
            nonce,
        };
        let reveal = initiator.handle(&a.identity, forged).unwrap().unwrap();
        responder.handle(&b.identity, reveal).unwrap();
        assert_ne!(
            initiator.confirmation().unwrap().emblem_seed,
            responder.confirmation().unwrap().emblem_seed
        );
    }

    #[test]
    fn relaying_over_two_tls_connections_gives_different_codes_and_no_pairing() {
        let (a, b) = (device(), device());
        // A transparent relay: messages are forwarded untouched, but the two
        // legs are separate TLS connections with different exporter values.
        let (mut initiator, mut responder) = exchange(&a, &b, [1; 32], [2; 32]);
        assert_ne!(
            initiator.confirmation().unwrap().emblem_seed,
            responder.confirmation().unwrap().emblem_seed
        );
        let confirm = initiator.accept(&a.identity, PairingTier::Mine).unwrap();
        assert_eq!(
            responder.handle(&b.identity, confirm).unwrap_err(),
            PairingError::BadSignature
        );
        assert!(responder.paired_peer().is_none());
    }

    #[test]
    fn confirm_signed_by_another_device_is_refused() {
        let (a, b, mallory) = (device(), device(), device());
        let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        // Mallory signs the right bytes with the wrong key.
        let transcript = initiator.transcript.unwrap();
        let forged = Message::Confirm {
            signature: mallory.identity.sign(&confirm_message(
                true,
                &transcript,
                PairingTier::Saved,
            )),
            tier: PairingTier::Saved,
        };
        assert_eq!(
            responder.handle(&b.identity, forged).unwrap_err(),
            PairingError::BadSignature
        );
        let _ = initiator.reject();
    }

    #[test]
    fn a_confirm_cannot_be_replayed_back_at_its_sender() {
        let (a, b) = (device(), device());
        let (mut initiator, _responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        let confirm = initiator.accept(&a.identity, PairingTier::Saved).unwrap();
        // Role byte in the signed bytes stops reflection.
        assert_eq!(
            initiator.handle(&a.identity, confirm).unwrap_err(),
            PairingError::BadSignature
        );
    }

    #[test]
    fn peer_rejection_closes_the_session() {
        let (a, b) = (device(), device());
        let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        let reject = responder.reject();
        assert_eq!(
            initiator.handle(&a.identity, reject).unwrap_err(),
            PairingError::PeerRejected
        );
        assert_eq!(
            initiator
                .accept(&a.identity, PairingTier::Saved)
                .unwrap_err(),
            PairingError::Closed
        );
    }

    #[test]
    fn out_of_order_messages_are_refused() {
        let (a, b) = (device(), device());
        let (mut initiator, _commit) =
            PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        assert_eq!(
            initiator
                .handle(&a.identity, Message::Reveal { nonce: [0; 32] })
                .unwrap_err(),
            PairingError::UnexpectedMessage
        );
        assert!(
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, Message::Reject).is_err()
        );
    }

    #[test]
    fn pairing_with_yourself_is_refused() {
        let a = device();
        let (_, commit) = PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        assert_eq!(
            PairingSession::respond(&a.identity, "Mac mini", CHANNEL, commit).unwrap_err(),
            PairingError::SelfPairing
        );
    }

    #[test]
    fn low_order_ephemeral_key_is_refused() {
        let (a, b) = (device(), device());
        let commit = Message::Commit {
            public_key: public_key_of(&a.identity),
            ephemeral: [0; 32],
            name: "Mac mini".into(),
            platform: 0,
            commitment: [0; 32],
            offer_id: None,
        };
        assert_eq!(
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, commit).unwrap_err(),
            PairingError::InvalidKey
        );
    }

    #[test]
    fn bad_device_names_are_refused() {
        let a = device();
        for name in ["", "line\nbreak", &"x".repeat(65)] {
            assert!(PairingSession::initiate(&a.identity, name, CHANNEL).is_err());
        }
    }

    #[test]
    fn decoding_is_strict() {
        let good = Message::Reveal { nonce: [5; 32] }.encode();
        assert!(Message::decode(&good).is_ok());
        assert!(Message::decode(&good[..good.len() - 1]).is_err());
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(Message::decode(&trailing).is_err());
        let mut bad_version = good.clone();
        bad_version[0] = 4;
        assert!(Message::decode(&bad_version).is_err());
        let mut bad_tag = good;
        bad_tag[1] = 99;
        assert!(Message::decode(&bad_tag).is_err());
        assert!(Message::decode(&[]).is_err());
    }

    #[test]
    fn messages_round_trip() {
        let (a, b) = (device(), device());
        let (_, commit) = PairingSession::initiate(&a.identity, "Mac mini", CHANNEL).unwrap();
        let (_, response) =
            PairingSession::respond(&b.identity, "Windows PC", CHANNEL, commit.clone()).unwrap();
        for message in [
            commit,
            response,
            Message::Reveal { nonce: [1; 32] },
            Message::Confirm {
                signature: [2; 64],
                tier: PairingTier::Once,
            },
            Message::Confirm {
                signature: [3; 64],
                tier: PairingTier::Saved,
            },
            Message::Confirm {
                signature: [4; 64],
                tier: PairingTier::Mine,
            },
            Message::Reject,
        ] {
            assert_eq!(Message::decode(&message.encode()).unwrap(), message);
        }
    }

    #[test]
    fn pairing_messages_carry_the_peer_platform() {
        let (a, b) = (device(), device());
        let (mut initiator, commit) = PairingSession::initiate_with_platform(
            &a.identity,
            "Mac mini",
            Platform::MacOs,
            CHANNEL,
        )
        .unwrap();
        let (mut responder, response) = PairingSession::respond_with_platform(
            &b.identity,
            "Windows PC",
            Platform::Windows,
            CHANNEL,
            commit,
        )
        .unwrap();
        assert_eq!(initiator.peer_platform(), None);
        assert_eq!(responder.peer_platform(), Some(Platform::MacOs));
        let reveal = initiator.handle(&a.identity, response).unwrap().unwrap();
        responder.handle(&b.identity, reveal).unwrap();
        assert_eq!(initiator.peer_platform(), Some(Platform::Windows));
        let confirm_a = initiator.accept(&a.identity, PairingTier::Saved).unwrap();
        responder.handle(&b.identity, confirm_a).unwrap();
        let confirm_b = responder.accept(&b.identity, PairingTier::Saved).unwrap();
        initiator.handle(&a.identity, confirm_b).unwrap();
        assert_eq!(initiator.paired_peer().unwrap().platform, Platform::Windows);
        assert_eq!(responder.paired_peer().unwrap().platform, Platform::MacOs);
    }

    #[test]
    fn typed_and_scan_flows_default_to_saved_and_honor_set_local_tier() {
        let (a, b) = (device(), device());
        let (mut initiator, mut responder) = exchange(&a, &b, CHANNEL, CHANNEL);
        responder.set_local_tier(PairingTier::Mine);
        assert!(responder.show_only(&b.identity).unwrap().is_none());
        let digits = responder.confirmation().unwrap().digits.clone();

        // Initiator leaves local_tier unset -> defaults to Saved.
        let confirm_a = initiator.enter_code(&a.identity, &digits).unwrap();
        let confirm_b = responder
            .handle(&b.identity, wire(&confirm_a))
            .unwrap()
            .unwrap();
        initiator.handle(&a.identity, wire(&confirm_b)).unwrap();
        assert_eq!(initiator.local_tier(), Some(PairingTier::Saved));
        assert_eq!(responder.local_tier(), Some(PairingTier::Mine));
        assert_eq!(initiator.tier(), Some(PairingTier::Saved));
        assert_eq!(responder.tier(), Some(PairingTier::Saved));
    }

    #[test]
    fn scan_to_pair_successful_exchange() {
        let (phone, computer) = (device(), device());
        let computer_pk = public_key_of(&computer.identity);
        let start = std::time::Instant::now();
        let mut scan_mgr = crate::pairing::scan::ScanOfferManager::new(
            start,
            computer_pk,
            vec!["192.168.1.10:5901".into()],
            None,
        )
        .unwrap();

        let payload = scan_mgr.current_payload();
        let (mut phone_session, commit) = PairingSession::initiate_scan_with_platform(
            &phone.identity,
            "Aziza's iPhone",
            Platform::Ios,
            CHANNEL,
            payload,
        )
        .unwrap();

        assert!(phone_session.is_scan_mode());
        assert_ne!(commit.encode(), [] as [u8; 0]);

        let (mut computer_session, response) = PairingSession::respond_with_platform(
            &computer.identity,
            "Living-room PC",
            Platform::Windows,
            CHANNEL,
            commit,
        )
        .unwrap();

        assert!(computer_session.is_scan_mode());
        assert_eq!(computer_session.offer_id(), phone_session.offer_id());

        // Phone receives Response, checks key tag, derives transcript and scan proof, sends Reveal
        let reveal = phone_session
            .handle(&phone.identity, response)
            .unwrap()
            .unwrap();
        let scan_proof = phone_session.scan_proof_message().unwrap();

        // Computer handles Reveal, transitions to AwaitScanProof
        assert!(
            computer_session
                .handle(&computer.identity, reveal)
                .unwrap()
                .is_none()
        );

        // Computer handles ScanProof message
        assert!(
            computer_session
                .handle(&computer.identity, scan_proof)
                .unwrap()
                .is_none()
        );
        let mac = computer_session.received_scan_proof().unwrap();
        let transcript = computer_session.transcript().unwrap();

        // Computer verifies proof using scan manager
        let verified_secret = scan_mgr
            .verify_proof(
                start,
                &computer_session.offer_id().unwrap(),
                &transcript,
                &mac,
            )
            .unwrap();
        assert_eq!(verified_secret, scan_mgr.current_payload().secret.0);
        computer_session
            .verify_scan_proof(&verified_secret)
            .unwrap();

        // Computer prompts user "Add Aziza's iPhone?" and clicks Add
        assert_eq!(computer_session.peer_name(), Some("Aziza's iPhone"));
        let confirm_computer = computer_session
            .accept(&computer.identity, PairingTier::Mine)
            .unwrap();

        // Phone receives computer's Confirm, verifies and sends its Confirm
        let confirm_phone = phone_session
            .handle(&phone.identity, confirm_computer)
            .unwrap()
            .unwrap();

        // Computer receives phone's Confirm and finishes
        assert!(
            computer_session
                .handle(&computer.identity, confirm_phone)
                .unwrap()
                .is_none()
        );

        assert!(phone_session.paired_peer().is_some());
        assert!(computer_session.paired_peer().is_some());
        assert_eq!(
            phone_session.paired_peer().unwrap().device_id,
            DeviceId::from_public_key(&computer_pk)
        );
        assert_eq!(
            computer_session.paired_peer().unwrap().device_id,
            DeviceId::from_public_key(&public_key_of(&phone.identity))
        );
    }

    #[test]
    fn scan_to_pair_wrong_key_tag_fails() {
        let (phone, computer, rogue) = (device(), device(), device());
        let rogue_pk = public_key_of(&rogue.identity);
        let start = std::time::Instant::now();
        let scan_mgr = crate::pairing::scan::ScanOfferManager::new(
            start,
            rogue_pk, // QR code has rogue's key tag
            vec!["192.168.1.10:5901".into()],
            None,
        )
        .unwrap();

        let payload = scan_mgr.current_payload();
        let (mut phone_session, commit) =
            PairingSession::initiate_scan(&phone.identity, "Aziza's iPhone", CHANNEL, payload)
                .unwrap();

        // Computer responds with its own public key (not rogue's)
        let (_computer_session, response) =
            PairingSession::respond(&computer.identity, "Living-room PC", CHANNEL, commit).unwrap();

        // Phone must detect mismatch between key tag and computer's public key
        let err = phone_session.handle(&phone.identity, response).unwrap_err();
        assert_eq!(err, PairingError::KeyTagMismatch);
    }

    #[test]
    fn scan_to_pair_wrong_proof_fails_verification() {
        let (phone, computer) = (device(), device());
        let computer_pk = public_key_of(&computer.identity);
        let start = std::time::Instant::now();
        let scan_mgr = crate::pairing::scan::ScanOfferManager::new(
            start,
            computer_pk,
            vec!["192.168.1.10:5901".into()],
            None,
        )
        .unwrap();

        let payload = scan_mgr.current_payload();
        let (mut phone_session, commit) =
            PairingSession::initiate_scan(&phone.identity, "Aziza's iPhone", CHANNEL, payload)
                .unwrap();

        let (mut computer_session, response) =
            PairingSession::respond(&computer.identity, "Living-room PC", CHANNEL, commit).unwrap();

        let reveal = phone_session
            .handle(&phone.identity, response)
            .unwrap()
            .unwrap();
        computer_session.handle(&computer.identity, reveal).unwrap();

        // Forged scan proof with wrong MAC
        let forged_proof = Message::ScanProof { mac: [0x99; 32] };
        computer_session
            .handle(&computer.identity, forged_proof)
            .unwrap();

        assert_eq!(
            computer_session
                .verify_scan_proof(&scan_mgr.current_payload().secret.0)
                .unwrap_err(),
            PairingError::WrongProof
        );
    }
}
