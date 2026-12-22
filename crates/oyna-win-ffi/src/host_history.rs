//! The Windows host's list of past sessions, kept beside the identity in
//! `sessions.json`. The list rules (bounded, stale rows closed, control is
//! sticky) are `oyna_core::history`'s, shared with the Mac and Android hosts;
//! this file only ties them to viewer addresses and the disk.
//!
//! No Windows types, so it is tested on every platform.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use oyna_core::history::{SessionHistory, SessionKind};

/// The file name inside the device directory. The shell reads it to draw the
/// list; only this module writes it.
pub(crate) const HISTORY_FILE: &str = "sessions.json";

/// What the shell shows for a visitor with no trust record.
pub(crate) const GUEST_NAME: &str = "Guest";

#[derive(Debug)]
pub(crate) struct HostHistory {
    history: SessionHistory,
    path: Option<PathBuf>,
    /// Viewers on screen now: address, row id, name.
    live: Vec<(SocketAddr, u64, String)>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl HostHistory {
    /// Loads the stored list; a row left open by a crash is closed.
    pub(crate) fn load(directory: Option<PathBuf>) -> Self {
        let path = directory.map(|dir| dir.join(HISTORY_FILE));
        let stored = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let mut history = SessionHistory::from_json(&stored);
        let closed = history.close_stale();
        let this = Self {
            history,
            path,
            live: Vec::new(),
        };
        if closed > 0 {
            this.save();
        }
        this
    }

    /// The engine has said who the viewer at `peer` is.
    pub(crate) fn started(
        &mut self,
        peer: SocketAddr,
        name: Option<&str>,
        kind: SessionKind,
        control: bool,
    ) {
        if self.live.iter().any(|(address, _, _)| *address == peer) {
            return;
        }
        let shown = name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(GUEST_NAME);
        let id = self.history.start(shown, kind, control, now());
        self.live.push((peer, id, shown.to_owned()));
        self.save();
    }

    pub(crate) fn files(&mut self, peer: SocketAddr, saved: u16) {
        if saved == 0 {
            return;
        }
        if let Some((_, id, _)) = self.live.iter().find(|(address, _, _)| *address == peer) {
            self.history.note_files(*id, u32::from(saved));
            self.save();
        }
    }

    pub(crate) fn ended(&mut self, peer: SocketAddr) {
        if let Some(index) = self
            .live
            .iter()
            .position(|(address, _, _)| *address == peer)
        {
            let (_, id, _) = self.live.swap_remove(index);
            self.history.end(id, now());
            self.save();
        }
    }

    /// The newest viewer on screen, for the banner; `None` when no one is.
    pub(crate) fn current_name(&self) -> Option<&str> {
        self.live.last().map(|(_, _, name)| name.as_str())
    }

    pub(crate) fn clear(&mut self) {
        self.history.clear();
        // Rows still on screen are gone from the list; they are not re-added
        // when they end.
        self.live.clear();
        self.save();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.history.newest_first().len()
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.with_extension("json.tmp");
        if std::fs::write(&temp, self.history.to_json()).is_ok() {
            let _ = std::fs::rename(&temp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, 5], port))
    }

    #[test]
    fn a_visit_is_kept_on_disk_with_its_name() {
        let dir = std::env::temp_dir().join(format!("oyna-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut history = HostHistory::load(Some(dir.clone()));
        history.started(addr(1), Some("Abu's iPhone"), SessionKind::Mine, true);
        assert_eq!(history.current_name(), Some("Abu's iPhone"));
        history.files(addr(1), 2);
        history.ended(addr(1));
        assert_eq!(history.current_name(), None);
        let again = HostHistory::load(Some(dir.clone()));
        let rows = again.history.newest_first();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].peer, "Abu's iPhone");
        assert_eq!(rows[0].files_received, 2);
        assert!(rows[0].ended_at.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_visitor_with_no_record_is_a_guest_and_counted_once() {
        let mut history = HostHistory::load(None);
        history.started(addr(2), None, SessionKind::Guest, false);
        history.started(addr(2), None, SessionKind::Guest, false);
        assert_eq!(history.current_name(), Some(GUEST_NAME));
        assert_eq!(history.len(), 1);
    }

    #[test]
    fn clearing_forgets_rows_on_screen_too() {
        let mut history = HostHistory::load(None);
        history.started(addr(3), Some("Desk"), SessionKind::Saved, false);
        history.clear();
        history.ended(addr(3));
        assert_eq!(history.len(), 0);
    }
}
