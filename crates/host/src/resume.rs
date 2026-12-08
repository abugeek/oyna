//! Fast resume token store (Phase 2 D8 / SC2).
//!
//! Issues short-lived single-use 32-byte tokens on connection and verifies them
//! on resumption within 60 seconds of drop.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use oyna_protocol::RESUME_TOKEN_LEN;

/// How long a resume token stays valid after creation (60 s per plan 18 / SC2).
pub const RESUME_TOKEN_LIFETIME: Duration = Duration::from_secs(60);
/// Maximum retained in-memory resume tokens to prevent unbounded growth under
/// rapid reconnect churn.
const MAX_RESUME_TOKENS: usize = 64;

#[derive(Debug, Clone)]
struct RetainedSession {
    peer_key: [u8; 32],
    created_at: Instant,
}

/// In-memory store for session resumption tokens.
#[derive(Debug, Default)]
pub struct ResumeTokenStore {
    tokens: Mutex<HashMap<[u8; RESUME_TOKEN_LEN], RetainedSession>>,
}

impl ResumeTokenStore {
    /// Create a new resume token store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Issue a new random 32-byte resume token for `peer_key`.
    pub fn issue(&self, peer_key: [u8; 32]) -> [u8; RESUME_TOKEN_LEN] {
        let mut token = [0u8; RESUME_TOKEN_LEN];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut token);
        let retained = RetainedSession {
            peer_key,
            created_at: Instant::now(),
        };
        let mut lock = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        lock.retain(|_, v| v.created_at.elapsed() <= RESUME_TOKEN_LIFETIME);
        while lock.len() >= MAX_RESUME_TOKENS {
            let Some(oldest) = lock
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| *k)
            else {
                break;
            };
            lock.remove(&oldest);
        }
        lock.insert(token, retained);
        token
    }

    /// Consume a token for `peer_key` (single use). Returns true if valid and matching.
    pub fn verify_and_consume(&self, token: &[u8; RESUME_TOKEN_LEN], peer_key: &[u8; 32]) -> bool {
        let mut lock = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        lock.retain(|_, v| v.created_at.elapsed() <= RESUME_TOKEN_LIFETIME);
        if let Some(retained) = lock.get(token)
            && retained.peer_key == *peer_key
            && retained.created_at.elapsed() <= RESUME_TOKEN_LIFETIME
        {
            lock.remove(token);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_issue_and_verify_single_use() {
        let store = ResumeTokenStore::new();
        let peer_key = [7u8; 32];
        let token = store.issue(peer_key);

        // Wrong peer key fails
        let wrong_key = [8u8; 32];
        assert!(!store.verify_and_consume(&token, &wrong_key));

        // Correct key succeeds once
        assert!(store.verify_and_consume(&token, &peer_key));

        // Second attempt fails (single use)
        assert!(!store.verify_and_consume(&token, &peer_key));
    }
}
