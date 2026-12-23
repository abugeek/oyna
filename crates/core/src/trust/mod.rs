//! Trust: which devices this one knows, what each may do, and how that
//! knowledge spreads and is taken back. See
//! `docs/design/phase-0-core-and-trust.md` section 3 and
//! `docs/tasks/27-device-tiers-once-saved-my-devices/IMPLEMENTATION_PLAN.md`.
//!
//! # Rules
//!
//! - A **personal** device ("My Devices") is trusted after a direct pairing
//!   (default: every permission) or an introduction. An introduced device gets
//!   the permissions the receiving device already grants to the introducer.
//! - A **saved** device is remembered one to one (default: view + control,
//!   "ask each time" enabled). Saved devices never join My Devices, never
//!   appear in or receive introductions, never sign records or approvals, and
//!   never access personal features.
//! - **Records** (introductions and revocations) are signed by a trusted
//!   personal device. A record about a subject is applied only if its counter
//!   is higher than any earlier one from the same signer about the same
//!   subject, which refuses replays and rollbacks.
//! - **Revocation is sticky**: a revoked key is refused in later introductions
//!   even if the record is older or newer. Only a fresh, direct pairing (which
//!   needs the person's unlock) brings it back, on that device.
//! - A device paired **just this once** is trusted in memory only, for one
//!   visit: no unlock, nothing stored, never part of the group (`once.rs`).
//! - Adding or removing trust asks the person to unlock the device first
//!   ([`KeyStore::authenticate`](crate::KeyStore::authenticate)). Receiving a
//!   record or an approval does not, because the person who unlocked is the
//!   one on the sending device.

mod approval;
mod once;
mod record;
mod store;

use std::fmt;
use std::time::Duration;

use crate::features::FeatureSwitches;
use crate::identity::{DeviceId, PUBLIC_KEY_LEN};
use crate::keystore::KeyStoreError;

pub use approval::{APPROVAL_LIFETIME, Approval, ApprovalRequest};
pub use once::{ONCE_LIFETIME, ONCE_RECONNECT_GRACE, ONCE_START_WINDOW};
pub(crate) use record::Reader;
pub use record::{RecordBody, SignedRecord};
pub use store::{ApprovalSummary, TrustStore, lock_trust};

/// Soft cap warning threshold for the number of devices in My Devices.
pub const MY_DEVICES_SOFT_CAP: usize = 8;
/// Duration of inactivity after which a My Device is flagged for review (90 days).
pub const MY_DEVICES_REVIEW_AFTER: Duration = Duration::from_hours(90 * 24);

/// What a peer may do to or with this device.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Permissions(u8);

impl Permissions {
    pub const NONE: Self = Self(0);
    /// See this device's screen.
    pub const VIEW: Self = Self(1);
    /// Send mouse, keyboard and touch input.
    pub const CONTROL: Self = Self(2);
    pub const CLIPBOARD: Self = Self(4);
    pub const FILES: Self = Self(8);
    /// Default permissions for a saved device: view and control.
    pub const SAVED_DEFAULT: Self = Self(3);
    /// Everything a personal device can hold; the default for your own devices.
    pub const ALL_PERSONAL: Self = Self(15);

    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Rebuilds permissions from stored bits; `None` if unknown bits are set.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !15 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[must_use]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = [
            (Self::VIEW, "view"),
            (Self::CONTROL, "control"),
            (Self::CLIPBOARD, "clipboard"),
            (Self::FILES, "files"),
        ];
        let set: Vec<&str> = names
            .iter()
            .filter(|(p, _)| self.contains(*p))
            .map(|(_, n)| *n)
            .collect();
        write!(f, "Permissions({})", set.join("|"))
    }
}

/// The operating system of a device, shown next to its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Unknown,
    Windows,
    MacOs,
    Ios,
    Android,
    Linux,
}

impl Platform {
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Windows => 1,
            Self::MacOs => 2,
            Self::Ios => 3,
            Self::Android => 4,
            Self::Linux => 5,
        }
    }

    /// Unrecognised values from newer versions read as `Unknown`.
    #[must_use]
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Windows,
            2 => Self::MacOs,
            3 => Self::Ios,
            4 => Self::Android,
            5 => Self::Linux,
            _ => Self::Unknown,
        }
    }
}

/// Which kind of trust relationship a device has with this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    /// "My Devices": the person's own group.
    Personal,
    /// Remembered one to one; never in the group.
    Saved,
}

/// One way to wake a trusted device that is asleep on the same network.
///
/// Plan 17 stores these with the device record: a viewer that has paired with
/// a Mac keeps its MAC and subnet broadcast so it can send a magic packet the
/// next time the Mac is not answering. The strings are the capabilities wire
/// form (`"3c:22:fb:12:34:56"`, `"192.168.1.255"`); [`WakeInterface::mac_bytes`]
/// and [`WakeInterface::broadcast_v4`] parse them for the wake code.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WakeInterface {
    /// Hardware address as six colon-separated hex octets.
    pub mac: String,
    /// IPv4 subnet broadcast address in dotted decimal.
    pub broadcast: String,
}

impl WakeInterface {
    /// Parses the MAC, accepting `:` or `-` separators.
    #[must_use]
    pub fn mac_bytes(&self) -> Option<[u8; 6]> {
        let separator = if self.mac.contains(':') { ':' } else { '-' };
        let mut mac = [0u8; 6];
        let mut parts = self.mac.split(separator);
        for byte in &mut mac {
            *byte = u8::from_str_radix(parts.next()?, 16).ok()?;
        }
        if parts.next().is_some() || self.mac.matches(separator).count() != 5 {
            return None;
        }
        Some(mac)
    }

    /// Parses the broadcast address.
    #[must_use]
    pub fn broadcast_v4(&self) -> Option<std::net::Ipv4Addr> {
        self.broadcast.parse().ok()
    }
}

/// Every interface a trusted device can be woken on.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WakeDetails {
    /// Reachable interfaces; an empty list is the same as no details.
    pub interfaces: Vec<WakeInterface>,
}

/// A device this one trusts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedDevice {
    pub public_key: [u8; PUBLIC_KEY_LEN],
    pub name: String,
    pub platform: Platform,
    pub kind: DeviceKind,
    pub permissions: Permissions,
    /// Unix seconds.
    pub added_at: u64,
    /// Public key of the device that introduced or approved this one.
    pub introduced_by: Option<[u8; PUBLIC_KEY_LEN]>,
    /// How to wake this device (plan 17). `None` for a device that has not
    /// reported wake details, and for every device on a host that is not
    /// itself woken by this viewer.
    pub wake: Option<WakeDetails>,
    /// This device's advertising key, learned over a mutually authenticated
    /// session (plan 14 PR2, OYN1 type 29) or, on a host, this device's own
    /// key when the login-window helper shares it.
    ///
    /// The key is what turns a stranger's random `rid` into a real name: a
    /// viewer computes today's and yesterday's rid for each trusted device and
    /// matches the scan. `None` until the host has sent it.
    pub adv_key: Option<[u8; crate::advertising::ADVERTISING_KEY_LEN]>,
    /// For Saved devices, whether to raise the Allow prompt on each connect.
    /// Ignored for Personal ("My Devices") peers.
    pub ask_each_time: bool,
    /// Unix seconds when this device was last seen (0 = never).
    pub last_seen: u64,
    /// Optional local-only nickname overriding `name` in the UI.
    pub nickname: Option<String>,
    /// Per-device feature toggles. Personal features remain gated on `kind`.
    pub feature_switches: FeatureSwitches,
}

impl TrustedDevice {
    #[must_use]
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.public_key)
    }

    #[must_use]
    pub const fn is_mine(&self) -> bool {
        matches!(self.kind, DeviceKind::Personal)
    }

    #[must_use]
    pub const fn is_saved(&self) -> bool {
        matches!(self.kind, DeviceKind::Saved)
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        self.nickname.as_deref().unwrap_or(&self.name)
    }
}

/// Something the UI should tell the person about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    /// Paired directly.
    Paired { device: DeviceId },
    /// Added through another device. Show "X was added by Y" with Undo.
    Introduced {
        device: DeviceId,
        introduced_by: DeviceId,
    },
    /// Removed from the group.
    Revoked { device: DeviceId },
}

/// Why a trust operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("malformed record: {0}")]
    Malformed(&'static str),
    #[error("key store: {0}")]
    KeyStore(#[from] KeyStoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("trust store file {0} exists but cannot be used; refusing to replace it")]
    Unusable(String),
    #[error("storage format error: {0}")]
    Format(String),
    #[error("signature does not verify")]
    BadSignature,
    #[error("the signer is not a trusted personal device")]
    NotTrusted,
    #[error("the record is older than one already seen")]
    Replay,
    #[error("the device was revoked")]
    Revoked,
    #[error("the record is about this device itself")]
    SelfReference,
    #[error("unknown device")]
    UnknownDevice,
    #[error("the device was paired directly, not introduced")]
    NotIntroduced,
    #[error("no such approval request")]
    UnknownApproval,
    #[error("the approval request has expired")]
    ApprovalExpired,
    #[error("cryptographic operation failed")]
    Crypto,
}
