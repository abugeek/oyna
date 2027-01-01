//! Drop: sends files from one device to another with one gesture, outside any
//! session (`docs/tasks/29-drop`).
//!
//! - [`DropDevice`] is this device: its identity, its trust store, its name.
//! - [`DropService`] receives. A computer hands it connections from the port it
//!   already listens on; a phone gives it a listener of its own.
//! - [`send`] sends, driven by [`SendCommand`]s while the finger still moves.
//!
//! The apps draw what they are told through [`ReceiveEvent`] and [`SendEvent`]
//! and never parse a packet. [`scene`] and [`sound`] are the moment on screen. Every rule about who may send is decided here, on
//! the receiving side, by [`oyna_core::access`]. A Drop connection carries file
//! and Drop messages only, so it can never open a screen, input or clipboard.
//! One message asks for a screen to be opened; after the person's yes that
//! happens over an ordinary session, with every check a session has.

pub mod clipboard;
mod finding;
pub mod near;
mod receive;
mod share;
pub use share::read_shared;
pub mod scene;
mod send;
pub mod shader;
pub mod sound;
mod wire;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use oyna_core::{
    Access, DeviceKind, Feature, FeatureContext, FeatureSwitches, Identity, Reach, TrustStore,
    access,
};
use oyna_protocol::{
    DROP_VERSION, DropHello, DropIntro, MAX_DROP_NAME, ProtocolError, TYPE_DROP_HELLO,
};
use tokio::io::AsyncRead;

pub use finding::{DROP_PORT, Identified, Meetings, NearestDevice, drop_socket};
pub use oyna_protocol::files::{FileSink, RiskKind, SinkError};
pub use oyna_protocol::{DropKind, DropMotion, DropNear};
pub use receive::{
    ANSWER_TIME, DropApp, DropService, MAX_DECLINES, MAX_TRANSFERS, NEARBY_WINDOW, OfferedItem,
    ReceiveEnd, ReceiveEvent, Receiving,
};
pub use send::{
    DropSource, DropTarget, SendCommand, SendError, SendEvent, battery, meet, request_action, send,
};

use wire::PacketReader;

// Exclusive request/ack bit in the authenticated Drop hello. Old receivers ignore it.
const BATTERY_REQUEST: u8 = 8;
const ACTION_REQUEST: u8 = 16;
const ACTION_WINDOW: Duration = Duration::from_secs(45);

/// Battery state (unknown, absent, discharging, charging, full, plugged) and percent.
/// 255 denotes unknown level. Absence and unknown state carry no level.
#[must_use]
pub fn valid_battery(value: u16) -> bool {
    matches!(value.to_be_bytes(), [0 | 1, 255] | [2..=5, 0..=100 | 255])
}

/// How long a TLS handshake or a `dropHello` may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a running transfer may go without a byte.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// A device's identity key.
pub type Key = [u8; 32];

/// This device, as Drop needs it.
#[derive(Clone, Debug)]
pub struct DropDevice {
    pub identity: Arc<Identity>,
    pub trust: Arc<Mutex<TrustStore>>,
    /// Shown to nearby strangers only, and only when this person opened up to
    /// them or is sending to them.
    pub name: String,
}

/// The device at the other end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropPeer {
    /// Proved by the handshake. The emblem comes from this.
    pub key: Key,
    /// The stored name of a trusted device. For a stranger it is only what they
    /// call themselves.
    pub name: String,
    /// `None` for a stranger, which includes a "Just this once" device.
    pub kind: Option<DeviceKind>,
    /// The `DROP_SHOWS_*` bits it announced.
    pub shows: u8,
}

/// Why a Drop connection ended early.
#[derive(Debug, thiserror::Error)]
pub enum DropError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("session: {0}")]
    Session(#[from] oyna_core::SessionError),
    #[error("protocol: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("the other device broke the rules: {0}")]
    Violation(&'static str),
    #[error("this device is not receiving from that device now")]
    NotReceiving,
    #[error("the other device is not the one that was picked")]
    WrongDevice,
    #[error("the other device hung up")]
    Closed,
    #[error("the other device took too long")]
    Timeout,
}

/// What the trust store says about a key right now.
#[derive(Clone, Copy)]
struct Standing {
    kind: Option<DeviceKind>,
    switches: FeatureSwitches,
}

impl Standing {
    fn access(self, feature: Feature, reach: Reach) -> Access {
        // Drop has no lock signals. Evaluate tier and switches under the
        // existing unlocked assumption. Neither feature requires target unlock.
        access(
            self.kind,
            feature,
            &FeatureContext {
                reach,
                sender_unlocked: true,
                target_locked: false,
            },
            &self.switches,
        )
    }
}

impl DropDevice {
    fn lock_trust(&self) -> Result<MutexGuard<'_, TrustStore>, DropError> {
        // An unusable store trusts no one, as in the TLS verifier.
        oyna_core::lock_trust(&self.trust).map_err(|_| DropError::NotReceiving)
    }

    /// Looks `key` up again. It is asked at the handshake, at the offer and at
    /// the answer, because a person can remove a device in between.
    ///
    /// On the trusted name a "Just this once" device is refused here: the TLS
    /// check accepts it while its visit lasts, but a visit is not a Drop. On
    /// the nearby name it is a stranger, and a removed device stays refused.
    fn standing(&self, key: &Key, nearby: bool) -> Result<Standing, DropError> {
        let trust = self.lock_trust()?;
        if trust.is_revoked(key) {
            return Err(DropError::NotReceiving);
        }
        let stored = trust.device(key).filter(|_| !trust.is_once(key));
        if stored.is_none() && !nearby {
            return Err(DropError::NotReceiving);
        }
        Ok(Standing {
            kind: stored.map(|device| device.kind),
            switches: stored.map_or(FeatureSwitches::NONE, |device| device.feature_switches),
        })
    }

    fn allows_action(&self, key: &Key, code: u8) -> bool {
        let Ok(store) = self.lock_trust() else {
            return false;
        };
        let required = match code {
            1..=11 => oyna_core::Permissions::CONTROL,
            12 => oyna_core::Permissions::FILES,
            _ => return false,
        };
        !store.is_revoked(key)
            && !store.is_once(key)
            && store
                .device(key)
                .is_some_and(|d| d.is_mine() && d.permissions.contains(required))
    }

    fn hello(&self, shows: u8, nearby: bool, name: &str) -> Result<Vec<u8>, DropError> {
        let intro = if nearby {
            // A name this device could not send must not stop the Drop.
            let name: String = name.chars().filter(|c| !c.is_control()).collect();
            let name = &name[..name.floor_char_boundary(MAX_DROP_NAME)];
            DropIntro::Nearby(if name.is_empty() { "Oyna" } else { name }.to_owned())
        } else {
            DropIntro::Trusted(*self.identity.advertising_key().as_bytes())
        };
        Ok(DropHello {
            version: DROP_VERSION,
            shows,
            intro,
        }
        .packet()?)
    }

    /// Reads the other side's `dropHello`. Between trusted devices this is also
    /// where each learns the key that lets it recognise the other nearby.
    async fn read_hello<R: AsyncRead + Unpin>(
        &self,
        reader: &mut PacketReader<R>,
        key: Key,
        nearby: bool,
    ) -> Result<(DropPeer, Standing), DropError> {
        let (kind, payload) = tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.next())
            .await
            .map_err(|_| DropError::Timeout)??;
        if kind != TYPE_DROP_HELLO {
            return Err(DropError::Violation("no hello first"));
        }
        let hello = DropHello::decode(&payload)?;
        let standing = self.standing(&key, nearby)?;
        let name = match hello.intro {
            DropIntro::Trusted(advertising) if !nearby => {
                let mut trust = self.lock_trust()?;
                if let Err(error) = trust.set_advertising_key(&key, advertising) {
                    // The Drop itself still works; only recognising it later fails.
                    tracing::warn!(%error, "could not store the device's advertising key");
                }
                trust
                    .device(&key)
                    .map_or_default(|device| device.display_name().to_owned())
            }
            DropIntro::Nearby(name) if nearby => name,
            _ => return Err(DropError::Violation("a hello for the other kind of Drop")),
        };
        Ok((
            DropPeer {
                key,
                name,
                kind: standing.kind,
                shows: hello.shows,
            },
            standing,
        ))
    }
}
