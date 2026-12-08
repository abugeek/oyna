//! TLS 1.3 session resumption for device sessions (plan 18, part A).
//!
//! A resume after a network blip should cost one round trip, not a full mutual
//! TLS handshake. Rustls can only resume when both ends keep state across
//! connections, and the default configurations keep none:
//!
//! - the client caches tickets in [`rustls::client::ClientSessionMemoryCache`]
//!   that must outlive the `ClientConfig` it was put in;
//! - the server issues tickets through `ServerConfig::session_storage`, which
//!   the default builder fills with a cache that lives only as long as that
//!   configuration value (and the device code builds one per connection).
//!
//! [`Resumption`] is that state for one runtime: a client ticket cache and a
//! server ticket store, both `Arc`-shared, so a viewer keeps the tickets a host
//! issued and a host keeps the sessions it may resume. [`super::client_config_with`]
//! and [`super::server_config_with`] wire them in.
//!
//! # What the store does and does not decide
//!
//! - **TLS 1.3 only.** Every configuration built by this crate offers TLS 1.3
//!   alone, and rustls offers `psk_dhe_ke` only, so a resumed session keeps a
//!   fresh Diffie-Hellman exchange (forward secrecy) and 0-RTT is never
//!   enabled (`ClientConfig::enable_early_data` and
//!   `ServerConfig::max_early_data_size` stay at their defaults), so a recorded
//!   early-data flight can never be replayed into a session.
//! - **Single use.** The host uses stateful resumption: the ticket is removed
//!   from [`TicketStore`] the moment it is presented, so a captured ticket
//!   cannot be replayed.
//! - **Ten minutes.** A ticket is refused after [`TICKET_LIFETIME`], the
//!   lifetime plan 18 asks for. A viewer that waits longer falls back to a full
//!   handshake instead of failing.
//! - **Authorization is not resumption.** Rustls deliberately does not re-run
//!   the certificate verifier on a resumed handshake ("resumption is a
//!   continuation of the previous session in terms of security policy"), so
//!   `oyna_core` re-checks the peer's identity key after every handshake with
//!   [`super::verify_peer`]. A revoked device is refused on a resume exactly as
//!   on a fresh connection.
//!
//! # Verification
//!
//! `super::tests` proves that a second device connection resumes, that the
//! resumed connection still reports the same peer key, that a ticket is single
//! use, and that a key the policy no longer trusts is refused on a resumed
//! attempt.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustls::client::{
    ClientSessionMemoryCache, ClientSessionStore, Resumption as ClientResumption,
};
use rustls::server::StoresServerSessions;

/// How long a host-issued ticket may be used to resume.
pub const TICKET_LIFETIME: Duration = Duration::from_mins(10);
/// How many peers one side remembers; a device group is small.
pub const RESUMPTION_CAPACITY: usize = 64;

/// The resumption state of one runtime, for both of its roles.
///
/// Clone it freely: every clone shares the same stores, so the viewer side and
/// the host side of a process can hold their own handles.
#[derive(Clone, Debug)]
pub struct Resumption {
    client: Arc<ClientSessionMemoryCache>,
    server: Arc<TicketStore>,
}

impl Default for Resumption {
    fn default() -> Self {
        Self::new()
    }
}

impl Resumption {
    /// A store for [`RESUMPTION_CAPACITY`] peers and the plan's ticket lifetime.
    #[must_use]
    pub fn new() -> Self {
        Self::with_ticket_lifetime(TICKET_LIFETIME)
    }

    /// A store whose server tickets expire after `lifetime`.
    ///
    /// Tests use short lifetimes; product code uses [`Resumption::new`].
    #[must_use]
    pub fn with_ticket_lifetime(lifetime: Duration) -> Self {
        Self {
            client: Arc::new(ClientSessionMemoryCache::new(RESUMPTION_CAPACITY)),
            server: Arc::new(TicketStore::new(lifetime, RESUMPTION_CAPACITY)),
        }
    }

    /// The client side: what a `ClientConfig` needs to store and present
    /// tickets. A new value per config is fine, because the tickets live in the
    /// shared [`ClientSessionStore`].
    #[must_use]
    pub fn client(&self) -> ClientResumption {
        let store: Arc<dyn ClientSessionStore> =
            Arc::clone(&self.client) as Arc<dyn ClientSessionStore>;
        ClientResumption::store(store)
    }

    /// The server side: the ticket store a `ServerConfig` fills and reads.
    #[must_use]
    pub fn server(&self) -> Arc<dyn StoresServerSessions> {
        Arc::clone(&self.server) as Arc<dyn StoresServerSessions>
    }

    /// How many unexpired tickets the host holds; a test reads this.
    #[must_use]
    pub fn server_tickets(&self) -> usize {
        self.server.live_tickets(Instant::now())
    }

    /// Exports active unexpired server tickets for persistence across restarts (Phase 2 D8).
    #[must_use]
    pub fn export_server_tickets(&self) -> Vec<ExportedServerTicket> {
        self.server.export()
    }

    /// Imports previously exported server tickets with their remaining lifetimes (Phase 2 D8).
    pub fn import_server_tickets(&self, tickets: Vec<ExportedServerTicket>) {
        self.server.import(tickets);
    }
}

/// A serialized server ticket for persistence across restarts (Phase 2 D8).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExportedServerTicket {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub remaining_secs: u64,
}

/// One stored ticket and when it stops being usable.
#[derive(Debug)]
struct Stored {
    value: Vec<u8>,
    expires: Instant,
}

/// Stateful (single-use) server tickets with a lifetime rustls does not impose.
///
/// Rustls' TLS 1.3 server memoises a ticket as an opaque id in
/// `ServerConfig::session_storage` and takes it out on presentation, which is
/// exactly the single-use behaviour plan 18 wants. Its own
/// `ServerSessionMemoryCache` has no expiry, though, so this store adds one.
#[derive(Debug)]
struct TicketStore {
    inner: Mutex<HashMap<Vec<u8>, Stored>>,
    lifetime: Duration,
    capacity: usize,
}

impl TicketStore {
    fn new(lifetime: Duration, capacity: usize) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            lifetime,
            capacity: capacity.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Vec<u8>, Stored>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live_tickets(&self, now: Instant) -> usize {
        self.lock()
            .values()
            .filter(|stored| stored.expires > now)
            .count()
    }

    fn export(&self) -> Vec<ExportedServerTicket> {
        let now = Instant::now();
        self.lock()
            .iter()
            .filter(|(_, stored)| stored.expires > now)
            .map(|(key, stored)| ExportedServerTicket {
                key: key.clone(),
                value: stored.value.clone(),
                remaining_secs: stored.expires.duration_since(now).as_secs(),
            })
            .collect()
    }

    fn import(&self, tickets: Vec<ExportedServerTicket>) {
        let now = Instant::now();
        let max_secs = self.lifetime.as_secs();
        let mut lock = self.lock();
        lock.retain(|_, stored| stored.expires > now);
        for ticket in tickets {
            if ticket.remaining_secs == 0 {
                continue;
            }
            // Clamp to `self.lifetime` so corrupt or tampered persisted TTLs
            // can never extend ticket validity or panic `Instant + Duration`.
            let ttl = Duration::from_secs(ticket.remaining_secs.min(max_secs));
            if ttl.is_zero() {
                continue;
            }
            if lock.len() >= self.capacity
                && !lock.contains_key(&ticket.key)
                && let Some(soonest) = lock
                    .iter()
                    .min_by_key(|(_, stored)| stored.expires)
                    .map(|(id, _)| id.clone())
            {
                lock.remove(&soonest);
            }
            lock.insert(
                ticket.key,
                Stored {
                    value: ticket.value,
                    expires: now + ttl,
                },
            );
        }
    }
}

impl StoresServerSessions for TicketStore {
    fn put(&self, key: Vec<u8>, value: Vec<u8>) -> bool {
        let now = Instant::now();
        let expires = now + self.lifetime;
        let mut tickets = self.lock();
        tickets.retain(|_, stored| stored.expires > now);
        if tickets.len() >= self.capacity
            && !tickets.contains_key(&key)
            && let Some(soonest) = tickets
                .iter()
                .min_by_key(|(_, stored)| stored.expires)
                .map(|(id, _)| id.clone())
        {
            tickets.remove(&soonest);
        }
        tickets.insert(key, Stored { value, expires });
        true
    }

    fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
        let now = Instant::now();
        let mut tickets = self.lock();
        match tickets.get(key) {
            Some(stored) if stored.expires > now => Some(stored.value.clone()),
            Some(_) => {
                tickets.remove(key);
                None
            }
            None => None,
        }
    }

    fn take(&self, key: &[u8]) -> Option<Vec<u8>> {
        let now = Instant::now();
        let mut tickets = self.lock();
        match tickets.remove(key) {
            Some(stored) if stored.expires > now => Some(stored.value),
            _ => None,
        }
    }

    fn can_cache(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_single_use() {
        let store = TicketStore::new(TICKET_LIFETIME, 4);
        assert!(store.put(b"id".to_vec(), b"state".to_vec()));
        assert_eq!(store.get(b"id"), Some(b"state".to_vec()));
        assert_eq!(
            store.take(b"id"),
            Some(b"state".to_vec()),
            "the host takes the ticket out on presentation"
        );
        assert_eq!(
            store.take(b"id"),
            None,
            "a captured ticket cannot be replayed"
        );
    }

    #[test]
    fn an_expired_ticket_is_refused() {
        let store = TicketStore::new(Duration::from_millis(1), 4);
        assert!(store.put(b"id".to_vec(), b"state".to_vec()));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(store.take(b"id"), None);
        assert_eq!(store.live_tickets(Instant::now()), 0);
    }

    #[test]
    fn the_store_keeps_its_capacity() {
        let store = TicketStore::new(TICKET_LIFETIME, 2);
        for id in 0..5u8 {
            assert!(store.put(vec![id], vec![id]));
        }
        assert_eq!(store.live_tickets(Instant::now()), 2);
    }

    #[test]
    fn server_tickets_can_be_exported_and_imported() {
        let store = Resumption::new();
        assert!(store.server.put(b"ticket1".to_vec(), b"state1".to_vec()));
        assert!(store.server.put(b"ticket2".to_vec(), b"state2".to_vec()));
        let exported = store.export_server_tickets();
        assert_eq!(exported.len(), 2);

        let restored = Resumption::new();
        assert_eq!(restored.server_tickets(), 0);
        restored.import_server_tickets(exported);
        assert_eq!(restored.server_tickets(), 2);
        assert_eq!(restored.server.take(b"ticket1"), Some(b"state1".to_vec()));
        assert_eq!(restored.server.take(b"ticket2"), Some(b"state2".to_vec()));
    }

    #[test]
    fn import_clamps_ttl_and_enforces_capacity() {
        let store = TicketStore::new(Duration::from_secs(60), 2);
        let tickets = vec![
            ExportedServerTicket {
                key: b"k1".to_vec(),
                value: b"v1".to_vec(),
                remaining_secs: u64::MAX,
            },
            ExportedServerTicket {
                key: b"k2".to_vec(),
                value: b"v2".to_vec(),
                remaining_secs: 10,
            },
            ExportedServerTicket {
                key: b"k3".to_vec(),
                value: b"v3".to_vec(),
                remaining_secs: 30,
            },
        ];
        store.import(tickets);
        assert_eq!(store.live_tickets(Instant::now()), 2);
        let exported = store.export();
        assert_eq!(exported.len(), 2);
        for ticket in exported {
            assert!(
                ticket.remaining_secs <= 60,
                "imported TTL {} must be clamped to store lifetime",
                ticket.remaining_secs
            );
        }
    }
}
