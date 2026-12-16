//! Past sessions on this host: who connected, when, for how long, and whether
//! they could control it.
//!
//! The banner says who is watching now; this answers "who was on my computer
//! yesterday?". It is device-local (it never syncs) and bounded: the newest
//! [`MAX_ENTRIES`] sessions are kept, and a stored file larger than
//! [`MAX_STORED_BYTES`] is not read at all, so a damaged file cannot make the
//! host allocate without limit.

use serde::{Deserialize, Serialize};

/// Sessions kept; older ones fall off.
pub const MAX_ENTRIES: usize = 100;
/// Largest stored document that is read.
pub const MAX_STORED_BYTES: usize = 256 * 1024;
/// Longest peer name kept, in characters.
pub const MAX_PEER_CHARS: usize = 64;

/// How the viewer was let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    /// One of the owner's own devices.
    Mine,
    /// A saved device of someone else.
    Saved,
    /// A one-time pairing.
    Once,
    /// A guest let in once from a prompt.
    Guest,
}

/// One past or current session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEntry {
    /// Local id, unique within this history.
    pub id: u64,
    /// The viewer's name as the host showed it.
    pub peer: String,
    /// How it was let in.
    pub kind: SessionKind,
    /// Unix seconds.
    pub started_at: u64,
    /// Unix seconds; `None` while the session runs, or when the host stopped
    /// before it could write the end.
    #[serde(default)]
    pub ended_at: Option<u64>,
    /// Whether the viewer could use mouse and keyboard.
    pub control: bool,
    /// Files saved from this viewer.
    #[serde(default)]
    pub files_received: u32,
}

impl SessionEntry {
    /// Seconds the session lasted, when it has an end.
    #[must_use]
    pub fn duration_secs(&self) -> Option<u64> {
        self.ended_at.map(|end| end.saturating_sub(self.started_at))
    }
}

/// The stored list, newest last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistory {
    #[serde(default)]
    version: u8,
    #[serde(default)]
    entries: Vec<SessionEntry>,
}

impl SessionHistory {
    /// An empty history.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }

    /// Reads a stored history. Anything unreadable or oversized gives an empty
    /// one: losing the list is better than a host that will not start.
    #[must_use]
    pub fn from_json(text: &str) -> Self {
        if text.len() > MAX_STORED_BYTES {
            return Self::new();
        }
        let Ok(mut history) = serde_json::from_str::<Self>(text) else {
            return Self::new();
        };
        history.version = 1;
        for entry in &mut history.entries {
            entry.peer = clean_peer(&entry.peer);
        }
        history.trim();
        history
    }

    /// The history as JSON for storage.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| String::from("{}"))
    }

    /// Records a session that just began and returns its id.
    pub fn start(&mut self, peer: &str, kind: SessionKind, control: bool, now: u64) -> u64 {
        let id = self
            .entries
            .iter()
            .map(|entry| entry.id)
            .max()
            .map_or(1, |max| max.saturating_add(1));
        self.entries.push(SessionEntry {
            id,
            peer: clean_peer(peer),
            kind,
            started_at: now,
            ended_at: None,
            control,
            files_received: 0,
        });
        self.trim();
        id
    }

    /// Records the end of a session. Ending one twice keeps the first end.
    pub fn end(&mut self, id: u64, now: u64) {
        if let Some(entry) = self.entry_mut(id)
            && entry.ended_at.is_none()
        {
            entry.ended_at = Some(now.max(entry.started_at));
        }
    }

    /// Records that control was granted or taken away during the session. The
    /// entry keeps "could control" once it was ever true.
    pub fn note_control(&mut self, id: u64, control: bool) {
        if let Some(entry) = self.entry_mut(id) {
            entry.control |= control;
        }
    }

    /// Records files saved from this viewer.
    pub fn note_files(&mut self, id: u64, saved: u32) {
        if let Some(entry) = self.entry_mut(id) {
            entry.files_received = entry.files_received.saturating_add(saved);
        }
    }

    /// Sessions still open from an earlier run of the host (it quit or
    /// crashed) cannot be running now; they stay without an end time, which
    /// the list shows as "ended unexpectedly", and stop counting as live.
    pub fn close_stale(&mut self) -> usize {
        let mut closed = 0;
        for entry in &mut self.entries {
            if entry.ended_at.is_none() {
                entry.ended_at = Some(entry.started_at);
                closed += 1;
            }
        }
        closed
    }

    /// Newest first, for the list.
    #[must_use]
    pub fn newest_first(&self) -> Vec<SessionEntry> {
        self.entries.iter().rev().cloned().collect()
    }

    /// Forgets every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn entry_mut(&mut self, id: u64) -> Option<&mut SessionEntry> {
        self.entries.iter_mut().find(|entry| entry.id == id)
    }

    fn trim(&mut self) {
        if self.entries.len() > MAX_ENTRIES {
            let extra = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..extra);
        }
    }
}

fn clean_peer(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_PEER_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        String::from("Unknown device")
    } else {
        String::from(trimmed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_recorded_from_start_to_end() {
        let mut history = SessionHistory::new();
        let id = history.start("Abu's iPhone", SessionKind::Mine, true, 1_000);
        history.note_files(id, 2);
        history.end(id, 1_090);
        let entry = &history.newest_first()[0];
        assert_eq!(entry.peer, "Abu's iPhone");
        assert_eq!(entry.duration_secs(), Some(90));
        assert_eq!(entry.files_received, 2);
        assert!(entry.control);
    }

    #[test]
    fn the_newest_session_is_listed_first_and_old_ones_fall_off() {
        let mut history = SessionHistory::new();
        for i in 0..(MAX_ENTRIES as u64 + 5) {
            history.start(&format!("d{i}"), SessionKind::Saved, false, i);
        }
        let list = history.newest_first();
        assert_eq!(list.len(), MAX_ENTRIES);
        assert_eq!(list[0].peer, format!("d{}", MAX_ENTRIES + 4));
        assert_eq!(list.last().unwrap().peer, "d5");
    }

    #[test]
    fn ending_twice_keeps_the_first_end() {
        let mut history = SessionHistory::new();
        let id = history.start("a", SessionKind::Guest, false, 10);
        history.end(id, 20);
        history.end(id, 99);
        assert_eq!(history.newest_first()[0].ended_at, Some(20));
    }

    #[test]
    fn control_granted_once_is_remembered() {
        let mut history = SessionHistory::new();
        let id = history.start("a", SessionKind::Once, false, 10);
        history.note_control(id, true);
        history.note_control(id, false);
        assert!(history.newest_first()[0].control);
    }

    #[test]
    fn names_are_cleaned_and_bounded() {
        let mut history = SessionHistory::new();
        history.start("\u{7}  ", SessionKind::Guest, false, 1);
        history.start(&"x".repeat(500), SessionKind::Guest, false, 2);
        let list = history.newest_first();
        assert_eq!(list[1].peer, "Unknown device");
        assert_eq!(list[0].peer.chars().count(), MAX_PEER_CHARS);
    }

    #[test]
    fn stored_history_round_trips_and_stale_sessions_close() {
        let mut history = SessionHistory::new();
        let open = history.start("left open", SessionKind::Mine, true, 50);
        let json = history.to_json();
        let mut read = SessionHistory::from_json(&json);
        assert_eq!(read.newest_first()[0].id, open);
        assert_eq!(read.close_stale(), 1);
        assert_eq!(read.newest_first()[0].ended_at, Some(50));
    }

    #[test]
    fn damaged_or_oversized_storage_reads_as_empty() {
        assert_eq!(
            SessionHistory::from_json("{not json")
                .newest_first()
                .as_slice(),
            &[]
        );
        let big = format!(
            "{{\"entries\":[], \"pad\":\"{}\"}}",
            "a".repeat(MAX_STORED_BYTES)
        );
        assert_eq!(
            SessionHistory::from_json(&big).newest_first().as_slice(),
            &[]
        );
    }
}
