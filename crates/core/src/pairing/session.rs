//! The pairing state machine for one exchange.

use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::rand::{SecureRandom, SystemRandom};

use super::derive::{
    commitment, confirm_message, confirmation, equal, transcript_hash, Confirmation, PartyRef,
};
use super::message::{validate_name, Message};
use super::PairingError;
use crate::identity::{verify, DeviceId, Identity, PUBLIC_KEY_LEN};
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    AwaitResponse,
    AwaitReveal,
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
        let session = Self {
            role: Role::Responder,
            step: Step::AwaitReveal,
            mode: Mode::Compare,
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
                Ok(None)
            }
            (Step::Confirming, Message::Confirm { signature }) => {
                let transcript = self.transcript.ok_or(PairingError::NotReady)?;
                let peer = self.peer.as_ref().ok_or(PairingError::NotReady)?;
                // The peer signs as the opposite role to ours.
                let signed = confirm_message(self.role == Role::Responder, &transcript);
                if !verify(&peer.public_key, &signed, &signature) {
                    return Err(PairingError::BadSignature);
                }
                self.peer_confirmed = true;
                let reply = if self.mode == Mode::Show && !self.local_accepted {
                    Some(self.accept_locally(identity)?)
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

    /// The person tapped Yes on the compare screen. Returns the `Confirm` to
    /// send.
    pub fn accept(&mut self, identity: &Identity) -> Result<Message, PairingError> {
        self.ensure_undecided()?;
        let message = self.accept_locally(identity)?;
        self.finish_if_ready();
        Ok(message)
    }

    /// This screen only shows the code; the person types it on the other
    /// device. Our `Confirm` is sent automatically once the peer's valid
    /// `Confirm` arrives, which only happens after it matched the typed code.
    /// Returns the `Confirm` right away if the peer's already arrived.
    pub fn show_only(&mut self, identity: &Identity) -> Result<Option<Message>, PairingError> {
        self.ensure_undecided()?;
        self.mode = Mode::Show;
        if !self.peer_confirmed {
            return Ok(None);
        }
        let message = self.accept_locally(identity)?;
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
        let message = self.accept_locally(identity)?;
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

    fn ensure_undecided(&self) -> Result<(), PairingError> {
        match self.step {
            Step::Confirming if !self.local_accepted && self.mode == Mode::Compare => Ok(()),
            Step::Done | Step::Failed => Err(PairingError::Closed),
            _ => Err(PairingError::NotReady),
        }
    }

    fn accept_locally(&mut self, identity: &Identity) -> Result<Message, PairingError> {
        if public_key_of(identity) != self.own.public_key {
            return Err(PairingError::InvalidKey);
        }
        let transcript = self.transcript.ok_or(PairingError::NotReady)?;
        let signed = confirm_message(self.role == Role::Initiator, &transcript);
        self.local_accepted = true;
        Ok(Message::Confirm {
            signature: identity.sign(&signed),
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
        assert!(responder
            .handle(&b.identity, wire(&reveal))
            .unwrap()
            .is_none());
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

        let confirm_a = initiator.accept(&a.identity).unwrap();
        assert!(initiator.paired_peer().is_none());
        assert!(responder
            .handle(&b.identity, wire(&confirm_a))
            .unwrap()
            .is_none());
        assert!(
            responder.paired_peer().is_none(),
            "own person has not accepted"
        );

        let confirm_b = responder.accept(&b.identity).unwrap();
        assert!(responder.paired_peer().is_some());
        initiator.handle(&a.identity, wire(&confirm_b)).unwrap();

        let seen_by_a = initiator.paired_peer().unwrap();
        assert_eq!(seen_by_a.public_key.as_slice(), b.identity.public_key());
        assert_eq!(seen_by_a.device_id, b.identity.device_id());
        assert_eq!(seen_by_a.name, "Windows PC");
        let seen_by_b = responder.paired_peer().unwrap();
        assert_eq!(seen_by_b.public_key.as_slice(), a.identity.public_key());
        assert_eq!(seen_by_b.name, "Mac mini");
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
        let confirm = initiator.accept(&a.identity).unwrap();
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
            signature: mallory.identity.sign(&confirm_message(true, &transcript)),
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
        let confirm = initiator.accept(&a.identity).unwrap();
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
            initiator.accept(&a.identity).unwrap_err(),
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
        bad_version[0] = 3;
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
            Message::Confirm { signature: [2; 64] },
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
        let confirm_a = initiator.accept(&a.identity).unwrap();
        responder.handle(&b.identity, confirm_a).unwrap();
        let confirm_b = responder.accept(&b.identity).unwrap();
        initiator.handle(&a.identity, confirm_b).unwrap();
        assert_eq!(initiator.paired_peer().unwrap().platform, Platform::Windows);
        assert_eq!(responder.paired_peer().unwrap().platform, Platform::MacOs);
    }
}
