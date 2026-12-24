//! Finding devices that take Drops: `_oyna-drop._tcp` (task 29, section 3.5).
//!
//! For computers. Phones advertise and browse with the system's own Bonjour and
//! read the same [`DropAdvert`].

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant, SystemTime};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use oyna_core::{DROP_SERVICE, DropAdvert, TrustedDevice};

use crate::advertiser::register_service;
use crate::{get_local_ip_set, pick_primary_ip, probe_broadcast, shutdown_mdns};

fn service_type() -> String {
    format!("{DROP_SERVICE}.local.")
}

/// Advertises this computer until it is let go of. Make a new one when the day,
/// the port or the "everyone nearby" window changes.
pub struct DropAdvertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl std::fmt::Debug for DropAdvertiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropAdvertiser").finish_non_exhaustive()
    }
}

impl DropAdvertiser {
    /// # Errors
    ///
    /// A message when the machine has no working mDNS.
    pub fn register(port: u16, advert: &DropAdvert, platform_word: &str) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let txt = advert
            .txt()
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        let label = advert.label(platform_word);
        let fullname = register_service(&daemon, &service_type(), &label, port, txt)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for DropAdvertiser {
    fn drop(&mut self) {
        match self.daemon.unregister(&self.fullname) {
            // Wait for the goodbye, or other screens keep showing this device.
            Ok(done) => {
                if let Err(error) = done.recv_timeout(Duration::from_secs(1)) {
                    tracing::debug!(?error, "no answer to the Drop goodbye");
                }
            }
            Err(error) => tracing::debug!(?error, "could not withdraw the Drop service"),
        }
        shutdown_mdns(&self.daemon);
    }
}

/// A device that takes Drops, as the network shows it. Nothing here is proved;
/// the handshake checks the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundDropTarget {
    pub ip: IpAddr,
    pub port: u16,
    pub advert: DropAdvert,
    /// The trusted device whose rotating id this is. `None` for a stranger, and
    /// for a device paired before Drop whose id is not known yet: see
    /// `oyna_drop::meet`.
    pub device: Option<[u8; 32]>,
}

/// A service that takes Drops, as the network shows it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropSpot {
    pub ip: IpAddr,
    pub port: u16,
    pub advert: DropAdvert,
}

/// Follows the devices that take Drops for as long as it is kept. This device
/// is among them, under its own id.
pub struct DropWatcher {
    daemon: ServiceDaemon,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The limit is for a network that is full of false services.
const MAX_SPOTS: usize = 128;

impl std::fmt::Debug for DropWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropWatcher").finish_non_exhaustive()
    }
}

impl DropWatcher {
    /// Calls `on_change` with everything there is, on a thread of its own, each
    /// time a device comes, changes or goes.
    ///
    /// # Errors
    ///
    /// A message when the machine has no working mDNS.
    pub fn start(on_change: impl Fn(Vec<DropSpot>) + Send + 'static) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let events = daemon.browse(&service_type()).map_err(|e| e.to_string())?;
        let thread = std::thread::Builder::new()
            .name("oyna-drop-watch".to_owned())
            .spawn(move || {
                let mut spots = BTreeMap::new();
                // Ends when the daemon below is shut down.
                while let Ok(event) = events.recv() {
                    if follow(&mut spots, event) {
                        on_change(spots.values().cloned().collect());
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            daemon,
            thread: Some(thread),
        })
    }
}

impl Drop for DropWatcher {
    fn drop(&mut self) {
        shutdown_mdns(&self.daemon);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("the Drop watcher panicked");
        }
    }
}

/// Whether `event` changed what is there.
fn follow(spots: &mut BTreeMap<String, DropSpot>, event: ServiceEvent) -> bool {
    match event {
        ServiceEvent::ServiceResolved(info) => {
            let addresses: Vec<IpAddr> = info
                .get_addresses()
                .iter()
                .map(mdns_sd::ScopedIp::to_ip_addr)
                .collect();
            let name = info.get_fullname().to_owned();
            let (Some(ip), Some(advert)) = (
                pick_primary_ip(&addresses),
                DropAdvert::from_txt(|key| info.get_property_val_str(key)),
            ) else {
                return spots.remove(&name).is_some();
            };
            if spots.len() >= MAX_SPOTS && !spots.contains_key(&name) {
                return false;
            }
            let spot = DropSpot {
                ip,
                port: info.get_port(),
                advert,
            };
            spots.insert(name, spot.clone()) != Some(spot)
        }
        ServiceEvent::ServiceRemoved(_, name) => spots.remove(&name).is_some(),
        _ => false,
    }
}

/// Looks for devices that take Drops for `timeout`, over Bonjour and, for
/// networks that block it, the broadcast probe.
#[must_use]
pub fn scan_drop_targets(timeout: Duration, devices: &[TrustedDevice]) -> Vec<FoundDropTarget> {
    let local_ips = get_local_ip_set();
    let mut found = Vec::new();
    std::thread::scope(|scope| {
        let probe = scope.spawn(|| probe_broadcast(timeout, &local_ips));
        browse(timeout, &mut found, |ip| !local_ips.contains(ip));
        for host in probe.join().unwrap_or_default() {
            // Read by the same rules as a Bonjour record; `None` is no target.
            let Some(open) = host.drop else { continue };
            let advert = DropAdvert::from_txt(|key| match key {
                "rid" => host.rid.as_deref(),
                "ver" => Some("1"),
                "open" => open.then_some("1"),
                "name" => Some(&host.name),
                _ => None,
            });
            let (Some(advert), Ok(ip)) = (advert, host.ip.parse()) else {
                continue;
            };
            found.push((ip, host.port, advert));
        }
    });
    resolve(found, devices, SystemTime::now())
}

fn browse(
    timeout: Duration,
    found: &mut Vec<(IpAddr, u16, DropAdvert)>,
    wanted: impl Fn(&IpAddr) -> bool,
) {
    let Ok(daemon) = ServiceDaemon::new() else {
        return;
    };
    if let Ok(events) = daemon.browse(&service_type()) {
        let deadline = Instant::now() + timeout;
        while let Ok(event) =
            events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            let ServiceEvent::ServiceResolved(info) = event else {
                continue;
            };
            let addresses: Vec<IpAddr> = info
                .get_addresses()
                .iter()
                .map(mdns_sd::ScopedIp::to_ip_addr)
                .filter(&wanted)
                .collect();
            if let (Some(ip), Some(advert)) = (
                pick_primary_ip(&addresses),
                DropAdvert::from_txt(|key| info.get_property_val_str(key)),
            ) {
                found.push((ip, info.get_port(), advert));
            }
        }
    }
    shutdown_mdns(&daemon);
}

/// One entry for each device, newest news first, with trusted ones named.
fn resolve(
    found: Vec<(IpAddr, u16, DropAdvert)>,
    devices: &[TrustedDevice],
    now: SystemTime,
) -> Vec<FoundDropTarget> {
    let mut targets: Vec<FoundDropTarget> = Vec::new();
    for (ip, port, advert) in found {
        if let Some(known) = targets.iter_mut().find(|t| t.advert.rid == advert.rid) {
            // The window can open or close while we look. Bonjour repeats an
            // instance when its record changes, so the last word counts.
            known.advert = advert;
            continue;
        }
        let device = oyna_core::resolve_rid(devices, &advert.rid, now).map(|d| d.public_key);
        targets.push(FoundDropTarget {
            ip,
            port,
            advert,
            device,
        });
    }
    targets
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn one_device_is_listed_once_with_its_latest_state() {
        let ip: IpAddr = "192.168.1.7".parse().unwrap();
        let closed = DropAdvert {
            rid: [3; 8],
            open_name: None,
        };
        let open = DropAdvert {
            open_name: Some("Honor".to_owned()),
            ..closed.clone()
        };
        let other = DropAdvert {
            rid: [4; 8],
            open_name: None,
        };
        let targets = resolve(
            vec![
                (ip, 5901, closed),
                (ip, 5901, open.clone()),
                (ip, 6000, other),
            ],
            &[],
            SystemTime::now(),
        );
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].advert, open);
        assert_eq!(targets[0].device, None);
    }

    /// Needs a network interface with multicast, so it is not part of CI:
    /// `cargo test -p oyna-bonjour-discovery -- --ignored`.
    #[test]
    #[ignore = "uses the real network"]
    fn an_advertised_device_is_found_and_then_says_goodbye() {
        let advert = DropAdvert {
            rid: [0x7e; 8],
            open_name: Some("Oyna test".to_owned()),
        };
        let advertiser = DropAdvertiser::register(5999, &advert, "Mac").unwrap();
        let look = || {
            let mut found = Vec::new();
            browse(Duration::from_secs(3), &mut found, |ip| !ip.is_loopback());
            found.retain(|(_, _, seen)| seen.rid == advert.rid);
            found
        };
        let found = look();
        assert_ne!(found.len(), 0);
        assert_eq!((found[0].1, &found[0].2), (5999, &advert));
        drop(advertiser);
        assert_eq!(look(), []);
    }

    #[test]
    #[ignore = "uses the real network"]
    fn a_device_is_followed_while_it_comes_and_goes() {
        let advert = DropAdvert {
            rid: [0x7f; 8],
            open_name: None,
        };
        let (sender, changes) = std::sync::mpsc::channel();
        let watcher = DropWatcher::start(move |spots| drop(sender.send(spots))).unwrap();
        let wait = |there: bool| {
            let until = Instant::now() + Duration::from_secs(8);
            while let Ok(spots) = changes.recv_timeout(until - Instant::now()) {
                if spots.iter().any(|spot| spot.advert == advert) == there {
                    return spots.len();
                }
            }
            panic!("it was never {there}");
        };
        let advertiser = DropAdvertiser::register(5998, &advert, "Windows").unwrap();
        wait(true);
        drop(advertiser);
        wait(false);
        drop(watcher);
        assert!(changes.recv().is_err(), "nothing is said after the end");
    }
}
