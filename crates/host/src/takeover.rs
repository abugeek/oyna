//! Session takeover coordination (Phase 2 D9 / SC3).
//!
//! When a trusted device with `control` connects while an active session exists,
//! the host can either report `IN_USE` with the active holder's name or, if
//! `takeover` was requested in `hello.flags`, coordinate seamless takeover by
//! notifying and disconnecting the previous viewer.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{mpsc, oneshot};

/// An active session's metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSessionInfo {
    pub peer_name: String,
    pub peer_key: [u8; 32],
    pub is_owner: bool,
}

/// What the host app can ask of the live session, besides a takeover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMessage {
    /// A notice the viewer shows (Phase 2 D4).
    Notice(String),
    /// Files the person picked on this computer for the viewer.
    SendFiles(Vec<PathBuf>),
}

/// Why [`SessionCoordinator::send_files`] could not hand the files over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFilesError {
    /// No device is connected.
    NoSession,
    /// The session is busy with earlier requests; try again in a moment.
    Busy,
}

/// Handle held by an active session to automatically unregister on drop.
#[derive(Debug)]
pub struct ActiveSessionRegistration {
    id: u64,
    coordinator: Arc<SessionCoordinator>,
}

impl Drop for ActiveSessionRegistration {
    fn drop(&mut self) {
        self.coordinator.unregister(self.id);
    }
}

type ActiveEntry = (
    u64,
    ActiveSessionInfo,
    oneshot::Sender<String>,
    mpsc::Sender<SessionMessage>,
);

/// Tracks the currently active session for takeover.
#[derive(Debug, Default)]
pub struct SessionCoordinator {
    next_id: AtomicU64,
    state: Mutex<Option<ActiveEntry>>,
}

impl SessionCoordinator {
    /// Create a new session coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a newly served session.
    pub fn register(
        self: &Arc<Self>,
        info: ActiveSessionInfo,
    ) -> (
        ActiveSessionRegistration,
        oneshot::Receiver<String>,
        mpsc::Receiver<SessionMessage>,
    ) {
        let (tx, rx) = oneshot::channel();
        let (notice_tx, notice_rx) = mpsc::channel(16);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *lock = Some((id, info, tx, notice_tx));
        (
            ActiveSessionRegistration {
                id,
                coordinator: Arc::clone(self),
            },
            rx,
            notice_rx,
        )
    }

    /// Get current active session info, if any.
    #[must_use]
    pub fn current_holder(&self) -> Option<ActiveSessionInfo> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|(_, info, _, _)| info.clone())
    }

    /// Send a non-fatal notice to the currently active session (Phase 2 D4).
    pub fn notify_active(&self, message: &str) {
        let lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, _, _, notice_tx)) = lock.as_ref() {
            let _ = notice_tx.try_send(SessionMessage::Notice(message.to_string()));
        }
    }

    /// Hands files to the live session, which offers them to its viewer.
    ///
    /// Returns the viewer's name for the app's "Sending to …" line. Whether
    /// the viewer may and can take files is the session's call; its answer
    /// arrives through `HostObserver::files_sent`.
    ///
    /// # Errors
    ///
    /// [`SendFilesError`] when there is no live session to hand them to.
    pub fn send_files(&self, paths: Vec<PathBuf>) -> Result<String, SendFilesError> {
        let lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, info, _, tx)) = lock.as_ref() else {
            return Err(SendFilesError::NoSession);
        };
        match tx.try_send(SessionMessage::SendFiles(paths)) {
            Ok(()) => Ok(info.peer_name.clone()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(SendFilesError::Busy),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(SendFilesError::NoSession),
        }
    }

    /// Try to take over the active session.
    ///
    /// # Errors
    ///
    /// Returns [`TakeoverError`] if there is no active session, or if a
    /// non-owner tries to take over an owner session.
    pub fn try_takeover(
        &self,
        requester_name: &str,
        is_requester_owner: bool,
    ) -> Result<(), TakeoverError> {
        let mut lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, info, _, _)) = lock.as_ref() else {
            return Err(TakeoverError::NoActiveSession);
        };

        // An owner can take over any session; non-owner can only take over non-owner.
        if !is_requester_owner && info.is_owner {
            return Err(TakeoverError::NotPermitted);
        }

        let Some((_, _, tx, _)) = lock.take() else {
            return Err(TakeoverError::NoActiveSession);
        };

        let message = format!("Taken over by {requester_name}");
        if let Err(e) = tx.send(message) {
            tracing::debug!("Active session receiver dropped before takeover notification: {e:?}");
        }
        Ok(())
    }

    /// Clear the registered session if it matches `id`.
    pub fn unregister(&self, id: u64) {
        let mut lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((reg_id, _, _, _)) = lock.as_ref()
            && *reg_id == id
        {
            *lock = None;
        }
    }

    /// Clear the registered session.
    pub fn clear(&self) {
        let mut lock = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *lock = None;
    }
}

/// Why a takeover request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeoverError {
    NoActiveSession,
    NotPermitted,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_coordinator_registration_and_takeover() {
        let coordinator = Arc::new(SessionCoordinator::new());
        let info = ActiveSessionInfo {
            peer_name: "MacBook".to_string(),
            peer_key: [1u8; 32],
            is_owner: true,
        };

        let (reg, mut rx, mut notice_rx) = coordinator.register(info.clone());
        assert_eq!(coordinator.current_holder(), Some(info));

        // Test non-fatal notice
        coordinator.notify_active("iPad wants to cast");
        assert_eq!(
            notice_rx.try_recv().unwrap(),
            SessionMessage::Notice("iPad wants to cast".to_owned())
        );

        // Non-owner cannot take over owner
        assert_eq!(
            coordinator.try_takeover("Visitor", false),
            Err(TakeoverError::NotPermitted)
        );

        // Owner can take over
        assert_eq!(coordinator.try_takeover("iPad", true), Ok(()));
        let notice = rx.try_recv().unwrap();
        assert_eq!(notice, "Taken over by iPad");

        drop(reg);
        assert_eq!(coordinator.current_holder(), None);
    }

    #[test]
    fn files_reach_the_live_session_and_nothing_else() {
        let coordinator = Arc::new(SessionCoordinator::new());
        assert_eq!(
            coordinator.send_files(vec![PathBuf::from("/tmp/a.txt")]),
            Err(SendFilesError::NoSession)
        );
        let info = ActiveSessionInfo {
            peer_name: "Abu's iPhone".to_string(),
            peer_key: [2u8; 32],
            is_owner: true,
        };
        let (reg, _rx, mut messages) = coordinator.register(info);
        assert_eq!(
            coordinator.send_files(vec![PathBuf::from("/tmp/a.txt")]),
            Ok("Abu's iPhone".to_owned())
        );
        assert_eq!(
            messages.try_recv().unwrap(),
            SessionMessage::SendFiles(vec![PathBuf::from("/tmp/a.txt")])
        );
        drop(reg);
        assert_eq!(
            coordinator.send_files(vec![PathBuf::from("/tmp/a.txt")]),
            Err(SendFilesError::NoSession)
        );
    }
}
