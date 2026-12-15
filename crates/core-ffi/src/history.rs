//! Past sessions on this host, for the "Recent sessions" list (Mac, Android).
//!
//! The host app stores the JSON itself; this keeps the bounds and the rules in
//! one place so every host lists the same thing.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use oyna_core::history::{SessionEntry, SessionHistory, SessionKind};

/// How the viewer was let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionKindFfi {
    /// One of the owner's own devices.
    Mine,
    /// Someone else's saved device.
    Saved,
    /// A one-time pairing.
    Once,
    /// A guest let in from a prompt.
    Guest,
}

impl From<SessionKindFfi> for SessionKind {
    fn from(kind: SessionKindFfi) -> Self {
        match kind {
            SessionKindFfi::Mine => Self::Mine,
            SessionKindFfi::Saved => Self::Saved,
            SessionKindFfi::Once => Self::Once,
            SessionKindFfi::Guest => Self::Guest,
        }
    }
}

impl From<SessionKind> for SessionKindFfi {
    fn from(kind: SessionKind) -> Self {
        match kind {
            SessionKind::Mine => Self::Mine,
            SessionKind::Saved => Self::Saved,
            SessionKind::Once => Self::Once,
            SessionKind::Guest => Self::Guest,
        }
    }
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SessionRecord {
    /// Local id.
    pub id: u64,
    /// The viewer's name.
    pub peer: String,
    /// How it was let in.
    pub kind: SessionKindFfi,
    /// Unix seconds.
    pub started_at: u64,
    /// Unix seconds; `None` while it runs.
    pub ended_at: Option<u64>,
    /// Whether it could use mouse and keyboard.
    pub control: bool,
    /// Files saved from it.
    pub files_received: u32,
}

impl From<SessionEntry> for SessionRecord {
    fn from(entry: SessionEntry) -> Self {
        Self {
            id: entry.id,
            peer: entry.peer,
            kind: entry.kind.into(),
            started_at: entry.started_at,
            ended_at: entry.ended_at,
            control: entry.control,
            files_received: entry.files_received,
        }
    }
}

/// The host's session history.
#[derive(Debug, uniffi::Object)]
pub struct SessionHistoryHandle {
    inner: Mutex<SessionHistory>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[uniffi::export]
impl SessionHistoryHandle {
    /// Reads the stored JSON (empty text for none). Sessions left open by an
    /// earlier run are closed, since none of them can still be running.
    #[uniffi::constructor]
    pub fn load(stored: String) -> Arc<Self> {
        let mut history = SessionHistory::from_json(&stored);
        history.close_stale();
        Arc::new(Self {
            inner: Mutex::new(history),
        })
    }

    /// JSON to store after every change.
    pub fn to_json(&self) -> String {
        self.lock().to_json()
    }

    /// Records a session that began now and returns its id.
    pub fn start(&self, peer: String, kind: SessionKindFfi, control: bool) -> u64 {
        self.lock().start(&peer, kind.into(), control, now())
    }

    /// Records that a session ended now.
    pub fn end(&self, id: u64) {
        self.lock().end(id, now());
    }

    /// Records a change of control during the session.
    pub fn note_control(&self, id: u64, control: bool) {
        self.lock().note_control(id, control);
    }

    /// Records files saved from this viewer.
    pub fn note_files(&self, id: u64, saved: u32) {
        self.lock().note_files(id, saved);
    }

    /// Newest first.
    pub fn entries(&self) -> Vec<SessionRecord> {
        self.lock()
            .newest_first()
            .into_iter()
            .map(SessionRecord::from)
            .collect()
    }

    /// Forgets every entry.
    pub fn clear(&self) {
        self.lock().clear();
    }
}

impl SessionHistoryHandle {
    fn lock(&self) -> std::sync::MutexGuard<'_, SessionHistory> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_session_started_and_ended_is_listed() {
        let history = SessionHistoryHandle::load(String::new());
        let id = history.start("Pixel".into(), SessionKindFfi::Mine, false);
        history.end(id);
        let reread = SessionHistoryHandle::load(history.to_json());
        let rows = reread.entries();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].peer, "Pixel");
        assert_eq!(rows[0].kind, SessionKindFfi::Mine);
        assert!(rows[0].ended_at.is_some());
    }
}
