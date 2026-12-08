//! Live delivery of headless approval requests.
//!
//! A host with no screen cannot ask its own person. It sends the request over
//! the sessions of devices the owner already trusts, and accepts the first
//! signed approval that comes back for the matching nonce.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oyna_core::{ApprovalRequest, DeviceEvent, Permissions, Platform};
use tokio::sync::broadcast;

use crate::DeviceRuntime;

/// How often a waiting request checks for an answer.
const POLL: Duration = Duration::from_millis(100);
/// Maximum remembered answered approval nonces to bound memory over long uptimes.
const MAX_ANSWERED: usize = 64;

struct HubState {
    /// The request waiting for an answer, encoded for the session channel.
    pending: Option<Vec<u8>>,
    /// Nonces that have a valid approval.
    answered: HashSet<[u8; 16]>,
    /// FIFO eviction order for `answered`.
    answered_order: VecDeque<[u8; 16]>,
}

/// Sends approval requests to trusted sessions and waits for a signed answer.
pub struct ApprovalHub {
    runtime: Arc<DeviceRuntime>,
    state: Mutex<HubState>,
    notify: broadcast::Sender<Vec<u8>>,
}

impl ApprovalHub {
    #[must_use]
    pub fn new(runtime: Arc<DeviceRuntime>) -> Self {
        let (notify, _) = broadcast::channel(16);
        Self {
            runtime,
            state: Mutex::new(HubState {
                pending: None,
                answered: HashSet::new(),
                answered_order: VecDeque::new(),
            }),
            notify,
        }
    }

    /// A connected trusted device subscribes to new requests.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Vec<u8>> {
        self.notify.subscribe()
    }

    /// The request a session should send as soon as it is trusted.
    ///
    /// An expired request is dropped instead of replayed on every later
    /// session: `wait` returning false does not clear the state by itself.
    #[must_use]
    pub fn pending(&self) -> Option<Vec<u8>> {
        let mut state = self.state.lock().ok()?;
        let bytes = state.pending.clone()?;
        if !request_is_live(&bytes, now_secs()) {
            state.pending = None;
            return None;
        }
        Some(bytes)
    }

    /// Asks for approval for `requester`; returns the encoded request.
    pub fn request(
        &self,
        requester_key: [u8; 32],
        requester_name: &str,
        requester_platform: Platform,
    ) -> Result<Vec<u8>, String> {
        let bytes = self
            .runtime
            .request_approval(requester_key, requester_name, requester_platform)
            .map_err(|error| error.to_string())?;
        if let Ok(mut state) = self.state.lock() {
            state.pending = Some(bytes.clone());
        }
        // No receivers is fine: the request is still available through
        // `pending` to the next trusted session.
        let _ = self.notify.send(bytes.clone());
        Ok(bytes)
    }

    /// Accepts an approval received on a trusted session.
    pub fn submit(&self, bytes: &[u8]) -> Result<DeviceEvent, String> {
        let approval = oyna_core::Approval::decode(bytes).map_err(|e| e.to_string())?;
        let event = self
            .runtime
            .apply_approval(bytes)
            .map_err(|error| error.to_string())?;
        if let Ok(mut state) = self.state.lock() {
            if state.answered.insert(approval.nonce) {
                state.answered_order.push_back(approval.nonce);
                while state.answered.len() > MAX_ANSWERED {
                    if let Some(oldest) = state.answered_order.pop_front() {
                        state.answered.remove(&oldest);
                    } else {
                        break;
                    }
                }
            }
            if state
                .pending
                .as_deref()
                .and_then(|pending| ApprovalRequest::decode(pending).ok())
                .is_some_and(|pending| pending.nonce == approval.nonce)
            {
                state.pending = None;
            }
        }
        Ok(event)
    }

    /// Waits for an approval of this request, or for it to expire.
    pub async fn wait(&self, request: &[u8]) -> bool {
        let Ok(request) = ApprovalRequest::decode(request) else {
            return false;
        };
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(request.expires_at.saturating_sub(now_secs()));
        loop {
            if self
                .state
                .lock()
                .is_ok_and(|state| state.answered.contains(&request.nonce))
            {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

impl std::fmt::Debug for ApprovalHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalHub").finish_non_exhaustive()
    }
}

/// The permissions an approving device offers by default.
#[must_use]
pub fn default_approval_permissions() -> Permissions {
    Permissions::ALL_PERSONAL
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Whether an encoded request is still worth sending to a trusted device.
fn request_is_live(bytes: &[u8], now: u64) -> bool {
    ApprovalRequest::decode(bytes).is_ok_and(|request| request.expires_at > now)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_request_is_not_offered_to_the_next_session() {
        let request = ApprovalRequest {
            host_key: [1; 32],
            requester_key: [2; 32],
            requester_name: "Stranger".to_owned(),
            requester_platform: Platform::Windows,
            nonce: [3; 16],
            expires_at: 100,
        }
        .encode();
        assert!(request_is_live(&request, 99));
        assert!(!request_is_live(&request, 100));
        assert!(!request_is_live(b"not a request", 0));
    }
}
