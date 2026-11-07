//! The display topology, saved before a session changes it and put back after.
//!
//! A session that matches the viewer's screen makes the virtual display the
//! only active output, so the PC's own screen goes dark. That is the reliable
//! way to be sure the game is on the display being captured, and it is also the
//! way to leave someone with a black screen and no way back if the host dies
//! mid-session.
//!
//! So the topology is written to disk *before* the change and cleared only
//! after a restore that worked. A host that dies leaves the file behind, and
//! the next start puts the displays back. The file is the promise that the
//! screen comes back.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One path in the display topology: a source scanning out to a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayPath {
    /// The source, as the OS numbers it.
    pub source_id: u32,
    /// The target, as the OS numbers it.
    pub target_id: u32,
    /// Whether this path is scanning out. An inactive path is a display that
    /// is connected but dark, and it has to be restored as inactive.
    pub active: bool,
    /// Where the desktop puts this display, in desktop coordinates.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// The refresh the path was running at, in millihertz.
    pub refresh_millihz: u32,
}

/// The whole topology: every path, active or not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayTopology {
    pub paths: Vec<DisplayPath>,
}

impl DisplayTopology {
    /// The paths that are scanning out.
    pub fn active(&self) -> impl Iterator<Item = &DisplayPath> {
        self.paths.iter().filter(|path| path.active)
    }

    /// Whether there is nothing to restore.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// The OS calls the store needs. A trait so the rules below can be tested
/// without a display attached.
pub trait DisplayConfig {
    /// The topology as it is now.
    fn capture(&self) -> Result<DisplayTopology, String>;
    /// Makes the topology the one given.
    fn apply(&self, topology: &DisplayTopology) -> Result<(), String>;
}

/// Where the saved topology lives between runs.
#[derive(Debug, Clone)]
pub struct TopologyStore {
    path: PathBuf,
}

impl TopologyStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, topology: &DisplayTopology) -> Result<(), String> {
        let json = serde_json::to_string_pretty(topology)
            .map_err(|error| format!("serialise the display topology: {error}"))?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
        std::fs::write(&self.path, json)
            .map_err(|error| format!("write {}: {error}", self.path.display()))
    }

    /// The saved topology, or `None` when there is none.
    pub fn load(&self) -> Result<Option<DisplayTopology>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|error| format!("parse {}: {error}", self.path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("read {}: {error}", self.path.display())),
        }
    }

    pub fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("remove {}: {error}", self.path.display())),
        }
    }
}

/// Holds the topology a session changed, and puts it back when the session
/// ends — including when it ends by panicking.
#[derive(Debug)]
pub struct TopologyGuard<'a, C: DisplayConfig> {
    config: &'a C,
    store: &'a TopologyStore,
    saved: DisplayTopology,
    restored: bool,
}

impl<'a, C: DisplayConfig> TopologyGuard<'a, C> {
    /// Saves the current topology. Nothing has changed yet when this returns,
    /// so a failure here means the caller must not change anything either.
    pub fn begin(config: &'a C, store: &'a TopologyStore) -> Result<Self, String> {
        let saved = config.capture()?;
        store.save(&saved)?;
        Ok(Self {
            config,
            store,
            saved,
            restored: false,
        })
    }

    /// Puts the topology back now, rather than at the end of the scope.
    pub fn restore(&mut self) -> Result<(), String> {
        if self.restored {
            return Ok(());
        }
        self.config.apply(&self.saved)?;
        // Only clear the file once the restore worked. A restore that failed
        // has to be retried at the next start, not forgotten.
        self.store.clear()?;
        self.restored = true;
        Ok(())
    }

    /// The topology this guard will put back.
    #[must_use]
    pub fn saved(&self) -> &DisplayTopology {
        &self.saved
    }
}

impl<C: DisplayConfig> Drop for TopologyGuard<'_, C> {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            tracing::error!(
                %error,
                "the display topology could not be restored; the next start will retry"
            );
        }
    }
}

/// Puts back a topology a previous run left behind, which is what a host that
/// died mid-session leaves.
///
/// Returns whether anything was restored.
pub fn recover(config: &impl DisplayConfig, store: &TopologyStore) -> Result<bool, String> {
    let saved = match store.load() {
        Ok(Some(saved)) => saved,
        Ok(None) => return Ok(false),
        Err(error) => {
            // Nothing can be restored from a file that will not parse, and
            // leaving it would make every start fail the same way.
            tracing::warn!(%error, "the saved display topology is unreadable; discarding it");
            store.clear()?;
            return Ok(false);
        }
    };

    if saved.is_empty() {
        store.clear()?;
        return Ok(false);
    }

    config.apply(&saved)?;
    store.clear()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn path(source_id: u32, active: bool) -> DisplayPath {
        DisplayPath {
            source_id,
            target_id: source_id + 100,
            active,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            refresh_millihz: 60_000,
        }
    }

    fn topology() -> DisplayTopology {
        DisplayTopology {
            paths: vec![path(1, true), path(2, false)],
        }
    }

    /// Records what was applied, and can be told to fail.
    #[derive(Default)]
    struct FakeConfig {
        current: RefCell<DisplayTopology>,
        applied: RefCell<Vec<DisplayTopology>>,
        fail_apply: bool,
    }

    impl FakeConfig {
        fn with(topology: DisplayTopology) -> Self {
            Self {
                current: RefCell::new(topology),
                ..Self::default()
            }
        }

        fn applied(&self) -> Vec<DisplayTopology> {
            self.applied.borrow().clone()
        }
    }

    impl DisplayConfig for FakeConfig {
        fn capture(&self) -> Result<DisplayTopology, String> {
            Ok(self.current.borrow().clone())
        }

        fn apply(&self, topology: &DisplayTopology) -> Result<(), String> {
            if self.fail_apply {
                return Err("the display is busy".to_string());
            }
            self.applied.borrow_mut().push(topology.clone());
            *self.current.borrow_mut() = topology.clone();
            Ok(())
        }
    }

    fn store() -> (tempfile::TempDir, TopologyStore) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = TopologyStore::new(directory.path().join("topology.json"));
        (directory, store)
    }

    #[test]
    fn begin_saves_the_topology_before_anything_changes() {
        let (_directory, store) = store();
        let config = FakeConfig::with(topology());

        let guard = TopologyGuard::begin(&config, &store).expect("the topology is saved");

        assert_eq!(guard.saved(), &topology());
        assert_eq!(
            store.load().expect("the file is readable"),
            Some(topology()),
            "the file must exist before the caller changes anything"
        );
        assert!(
            config.applied().is_empty(),
            "begin must not change the topology itself"
        );
    }

    #[test]
    fn dropping_the_guard_puts_the_topology_back() {
        let (_directory, store) = store();
        let config = FakeConfig::with(topology());

        {
            let _guard = TopologyGuard::begin(&config, &store).expect("the topology is saved");
            // The session blanks the physical display.
            config
                .apply(&DisplayTopology {
                    paths: vec![path(9, true)],
                })
                .expect("the fake accepts");
        }

        assert_eq!(
            config.applied().last(),
            Some(&topology()),
            "the last thing applied must be the saved topology"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "a clean end clears the file"
        );
    }

    #[test]
    fn a_restore_that_fails_leaves_the_file_for_the_next_start() {
        let (_directory, store) = store();
        let config = FakeConfig {
            fail_apply: true,
            ..FakeConfig::with(topology())
        };

        {
            let _guard = TopologyGuard::begin(&config, &store).expect("the topology is saved");
        }

        assert_eq!(
            store.load().expect("the file is readable"),
            Some(topology()),
            "a failed restore must be retried, not forgotten"
        );
    }

    #[test]
    fn restoring_twice_applies_once() {
        let (_directory, store) = store();
        let config = FakeConfig::with(topology());

        let mut guard = TopologyGuard::begin(&config, &store).expect("the topology is saved");
        guard.restore().expect("the fake accepts");
        guard.restore().expect("the fake accepts");
        drop(guard);

        assert_eq!(config.applied().len(), 1);
    }

    #[test]
    fn recover_puts_back_what_a_crash_left() {
        let (_directory, store) = store();
        store.save(&topology()).expect("the file is written");

        // The host died with the physical display dark.
        let config = FakeConfig::with(DisplayTopology {
            paths: vec![path(9, true)],
        });

        assert!(recover(&config, &store).expect("the restore works"));
        assert_eq!(config.applied(), [topology()]);
        assert_eq!(store.load().expect("the file is readable"), None);
    }

    #[test]
    fn recover_does_nothing_when_there_is_no_file() {
        let (_directory, store) = store();
        let config = FakeConfig::with(topology());

        assert!(!recover(&config, &store).expect("nothing to do"));
        assert!(config.applied().is_empty(), "nothing was applied");
    }

    #[test]
    fn an_unreadable_file_is_discarded_rather_than_retried_forever() {
        let (_directory, store) = store();
        std::fs::write(store.path(), "{ this is not json").expect("the file is written");
        let config = FakeConfig::with(topology());

        assert!(!recover(&config, &store).expect("the bad file is discarded"));
        assert!(config.applied().is_empty(), "nothing was applied");
        assert_eq!(
            store.load().expect("the file is gone"),
            None,
            "a file that will not parse must not fail every start"
        );
    }

    #[test]
    fn an_empty_topology_is_not_restored() {
        let (_directory, store) = store();
        store
            .save(&DisplayTopology::default())
            .expect("the file is written");
        let config = FakeConfig::with(topology());

        assert!(!recover(&config, &store).expect("nothing to restore"));
        assert!(config.applied().is_empty(), "nothing was applied");
    }

    #[test]
    fn the_topology_round_trips_through_the_file() {
        let (_directory, store) = store();
        let saved = DisplayTopology {
            paths: vec![
                DisplayPath {
                    source_id: 1,
                    target_id: 4352,
                    active: true,
                    x: -1920,
                    y: 0,
                    width: 2732,
                    height: 2048,
                    refresh_millihz: 120_000,
                },
                path(2, false),
            ],
        };

        store.save(&saved).expect("the file is written");
        assert_eq!(store.load().expect("the file is readable"), Some(saved));
    }

    #[test]
    fn only_the_active_paths_are_reported_as_scanning_out() {
        let topology = topology();
        let active: Vec<u32> = topology.active().map(|path| path.source_id).collect();
        assert_eq!(active, [1]);
    }
}
