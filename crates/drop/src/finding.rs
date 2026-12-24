//! Learning which of this person's devices is behind what the network and the
//! air show, for the apps on every platform (task 29, sections 3.5 and 3.6).

use std::collections::{BTreeSet, HashMap};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use oyna_core::{BEACON_LEN, RID_LEN, TrustStore, TrustedDevice, is_beacon};
use tokio::net::ToSocketAddrs;

use crate::near::Nearness;
use crate::{DropDevice, DropError, Key, meet};

/// Always the same, so a device that missed the news of a restart, as happens
/// on a weak Wi-Fi, still knocks at the right door.
pub const DROP_PORT: u16 = 5905;

/// Opens `port`, or any free one when another program has it.
///
/// # Errors
///
/// When the system gives no port at all.
pub fn drop_socket(port: u16) -> std::io::Result<TcpListener> {
    // The first two take IPv4 too; the last is for a system without IPv6.
    both_families(port)
        .or_else(|_| both_families(0))
        .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)))
        .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
}

#[cfg(not(windows))]
fn both_families(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv6Addr::UNSPECIFIED, port))
}

/// Windows keeps a new IPv6 socket to IPv6 until it is told otherwise, and
/// `std` has no way to say so.
#[cfg(windows)]
fn both_families(port: u16) -> std::io::Result<TcpListener> {
    let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
    socket.set_only_v6(false)?;
    socket.bind(&std::net::SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

/// Times one unknown id is asked who it is, for one state of the trust list.
const MEETINGS: u8 = 3;
/// Ids remembered at once. Anyone on the network can make them up.
const MAX_MEETINGS: usize = 256;

/// Who is behind a scanned id.
#[derive(Clone, Debug, Default)]
pub struct Identified {
    /// `None` for a stranger, or a device that didn't answer.
    pub device: Option<TrustedDevice>,
    /// Try once more in a few seconds. Right after pairing, the other device may
    /// not have stored this one yet.
    pub again: bool,
}

/// Which unknown ids were already asked, so strangers aren't asked for ever.
#[derive(Debug, Default)]
pub struct Meetings(Mutex<Tries>);

#[derive(Debug, Default)]
struct Tries {
    /// Whom this device trusted then. A new one may be behind any id.
    trusted: BTreeSet<Key>,
    tries: HashMap<[u8; RID_LEN], u8>,
}

impl Meetings {
    /// Names the trusted device behind `rid`. When nobody matches and a trusted
    /// device has never said how to recognise it, this asks the one at `address`,
    /// which is remembered from then on.
    ///
    /// Call it for every id again whenever the trust list changed: a device that
    /// was a stranger a moment ago may be one of ours now.
    ///
    /// # Errors
    ///
    /// [`DropError::NotReceiving`] when the trust list can't be read.
    pub async fn identify(
        &self,
        device: &DropDevice,
        rid: [u8; RID_LEN],
        address: impl ToSocketAddrs,
    ) -> Result<Identified, DropError> {
        let known = device
            .lock_trust()?
            .device_for_rid(&rid, SystemTime::now())
            .cloned();
        if known.is_some() {
            return Ok(Identified {
                device: known,
                again: false,
            });
        }
        let Some(last) = self.may_meet(device, rid)? else {
            return Ok(Identified::default());
        };
        match meet(device, address).await {
            Ok(peer) => Ok(Identified {
                device: device
                    .lock_trust()?
                    .devices()
                    .into_iter()
                    .find(|known| known.public_key == peer.key),
                again: false,
            }),
            Err(error) => {
                tracing::info!(%error, last, "an unknown device was not met");
                Ok(Identified {
                    device: None,
                    again: !last,
                })
            }
        }
    }

    /// Whether to ask who is behind `rid`, and then whether it is the last time.
    fn may_meet(&self, device: &DropDevice, rid: [u8; RID_LEN]) -> Result<Option<bool>, DropError> {
        let (trusted, unmet) = {
            let trust = device.lock_trust()?;
            let devices = trust.devices();
            (
                devices.iter().map(|device| device.public_key).collect(),
                devices
                    .iter()
                    .any(|device| trust.advertising_key_for(&device.public_key).is_none()),
            )
        };
        // Every change below is one step, so a poisoned state is still whole.
        let mut meetings = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if meetings.trusted != trusted || meetings.tries.len() >= MAX_MEETINGS {
            *meetings = Tries {
                trusted,
                tries: HashMap::new(),
            };
        }
        if !unmet {
            return Ok(None);
        }
        let tries = meetings.tries.entry(rid).or_insert(0);
        if *tries >= MEETINGS {
            return Ok(None);
        }
        *tries += 1;
        Ok(Some(*tries == MEETINGS))
    }
}

/// Service UUIDs remembered at once, and for how long. Every reading of a
/// device repeats the same one, and working out whose it is costs a hash for
/// each trusted device.
const MOST_BEACONS: usize = 256;
const BEACON_MEMORY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Listening {
    near: Nearness,
    whose: HashMap<[u8; BEACON_LEN], (Instant, Option<Key>)>,
}

/// Names the nearest of the trusted devices from what Bluetooth hears. Make one
/// for each time the sending screen opens. It only suggests; the person sends.
pub struct NearestDevice {
    trust: Arc<Mutex<TrustStore>>,
    began: Instant,
    listening: Mutex<Listening>,
}

impl std::fmt::Debug for NearestDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NearestDevice").finish_non_exhaustive()
    }
}

impl NearestDevice {
    #[must_use]
    pub fn new(trust: Arc<Mutex<TrustStore>>) -> Self {
        Self {
            trust,
            began: Instant::now(),
            listening: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Listening> {
        self.listening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn whose(&self, beacon: &[u8; BEACON_LEN]) -> Option<Key> {
        oyna_core::lock_trust(&self.trust)
            .ok()?
            .device_for_beacon(beacon, SystemTime::now())
            .map(|device| device.public_key)
    }

    /// One service UUID from the air, with its strength in dBm. Anything that
    /// isn't a trusted device's is ignored.
    pub fn heard(&self, uuid: &[u8], dbm: i16) {
        let Ok(beacon) = <[u8; BEACON_LEN]>::try_from(uuid) else {
            return;
        };
        if !is_beacon(&beacon) {
            return;
        }
        let now = Instant::now();
        let mut listening = self.lock();
        listening
            .whose
            .retain(|_, (at, _)| now.duration_since(*at) < BEACON_MEMORY);
        let known = listening.whose.get(&beacon).map(|(_, device)| *device);
        let device = match known {
            Some(device) => device,
            // Somebody is filling the air with false ones.
            None if listening.whose.len() >= MOST_BEACONS => None,
            None => {
                let device = self.whose(&beacon);
                listening.whose.insert(beacon, (now, device));
                device
            }
        };
        if let Some(device) = device {
            let at = now.duration_since(self.began).as_secs_f64();
            listening.near.heard(device, dbm, at);
        }
    }

    /// The nearest device among those `ready` to receive, or nothing while it
    /// isn't clear. Ask a few times a second.
    #[must_use]
    pub fn nearest(&self, ready: &[Key]) -> Option<Key> {
        let at = self.began.elapsed().as_secs_f64();
        self.lock().near.nearest(ready, at)
    }

    /// How strongly a device is heard, in dBm, for measuring.
    #[must_use]
    pub fn level(&self, key: &Key) -> Option<i16> {
        self.lock().near.level(key)
    }

    /// Beacons remembered, for the tests.
    #[doc(hidden)]
    #[must_use]
    pub fn remembered(&self) -> usize {
        self.lock().whose.len()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_restarted_receiver_keeps_its_port_unless_it_is_taken() {
        let port_of = |socket: &TcpListener| socket.local_addr().unwrap().port();
        let first = drop_socket(0).unwrap();
        let port = port_of(&first);
        assert_ne!(port_of(&drop_socket(port).unwrap()), port);
        drop(first);
        assert_eq!(port_of(&drop_socket(port).unwrap()), port);
    }

    #[test]
    fn a_receiver_takes_both_kinds_of_address() {
        let socket = drop_socket(0).unwrap();
        let port = socket.local_addr().unwrap().port();
        std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        if socket.local_addr().unwrap().is_ipv6() {
            std::net::TcpStream::connect((Ipv6Addr::LOCALHOST, port)).unwrap();
        }
    }
}
