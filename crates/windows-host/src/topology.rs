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
    /// A readable summary, for logs and for telling the person what will come
    /// back.
    pub paths: Vec<DisplayPath>,
    /// The OS's own path array, verbatim, so a restore is exact rather than
    /// reconstructed from the summary. Empty on a platform that does not need
    /// it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_paths: Vec<u8>,
    /// The OS's own mode array, verbatim. See [`Self::raw_paths`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_modes: Vec<u8>,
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
    /// Makes `target_id` the only display that is scanning out, keeping the
    /// mode it is already running. Every other display goes dark.
    ///
    /// This is the step that puts the game on the display being captured
    /// without moving a window: there is only one display left, so there is
    /// nowhere else for it to be.
    fn isolate(&self, target_id: u32) -> Result<(), String>;
    /// The target id of the display whose friendly name contains `name`, if it
    /// is scanning out.
    ///
    /// The friendly name is the one Windows shows in Display settings, which
    /// for the virtual display comes from the EDID's monitor-name descriptor.
    /// It is the same name the capture side matches on, so the display that is
    /// isolated is the display that is captured.
    fn target_named(&self, name: &str) -> Result<Option<u32>, String>;
}

/// A shared config is still a config.
///
/// The guard owns the config it is given, so a caller that wants to look at the
/// same display afterwards — a test, or a session that reports what it changed
/// — hands it a shared handle instead of a borrow.
impl<T: DisplayConfig + ?Sized> DisplayConfig for std::rc::Rc<T> {
    fn capture(&self) -> Result<DisplayTopology, String> {
        (**self).capture()
    }

    fn apply(&self, topology: &DisplayTopology) -> Result<(), String> {
        (**self).apply(topology)
    }

    fn isolate(&self, target_id: u32) -> Result<(), String> {
        (**self).isolate(target_id)
    }

    fn target_named(&self, name: &str) -> Result<Option<u32>, String> {
        (**self).target_named(name)
    }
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
pub struct TopologyGuard<C: DisplayConfig> {
    config: C,
    store: TopologyStore,
    saved: DisplayTopology,
    restored: bool,
}

impl<C: DisplayConfig> TopologyGuard<C> {
    /// Saves the current topology. Nothing has changed yet when this returns,
    /// so a failure here means the caller must not change anything either.
    ///
    /// The guard owns what it is given, so it can outlive the scope that built
    /// it — a session keeps it for as long as the session runs.
    pub fn begin(config: C, store: TopologyStore) -> Result<Self, String> {
        let saved = config.capture()?;
        store.save(&saved)?;
        Ok(Self {
            config,
            store,
            saved,
            restored: false,
        })
    }

    /// Makes `target_id` the only display that is scanning out.
    ///
    /// If it fails, the topology is put back and the file cleared before the
    /// error is returned: a session that never started must not leave a dark
    /// screen behind.
    pub fn isolate(&mut self, target_id: u32) -> Result<(), String> {
        if let Err(error) = self.config.isolate(target_id) {
            if let Err(undo) = self.restore() {
                tracing::error!(
                    %undo,
                    "a failed display isolation could not be undone; the next start will retry"
                );
            }
            return Err(error);
        }
        Ok(())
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

    /// The display the guard is holding, for reads that do not change it.
    #[must_use]
    pub fn config(&self) -> &C {
        &self.config
    }
}

impl<C: DisplayConfig> Drop for TopologyGuard<C> {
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

#[cfg(target_os = "windows")]
#[allow(unsafe_code)] // QueryDisplayConfig and SetDisplayConfig are unsafe by nature.
mod windows_config {
    use std::mem::size_of;

    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
        QueryDisplayConfig, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        SetDisplayConfig,
    };
    use windows::Win32::Foundation::WIN32_ERROR;

    use super::{DisplayConfig, DisplayPath, DisplayTopology};

    /// `DISPLAYCONFIG_PATH_ACTIVE` from `wingdi.h`.
    const PATH_ACTIVE: u32 = 0x0000_0001;

    /// The real display configuration, through the OS's own API.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct WindowsDisplayConfig;

    /// A NUL-terminated UTF-16 field as a `String`.
    fn wide_to_string(wide: &[u16]) -> String {
        let end = wide
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..end])
    }

    /// The bytes of a `#[repr(C)]` slice, for the store.
    fn as_bytes<T: Copy>(values: &[T]) -> Vec<u8> {
        // SAFETY: every type here is `#[repr(C)]` plain data with no padding
        // the OS does not also have.
        unsafe {
            std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
                .to_vec()
        }
    }

    /// The slice back out of the store.
    fn from_bytes<T: Copy>(bytes: &[u8]) -> Result<Vec<T>, String> {
        if !bytes.len().is_multiple_of(size_of::<T>()) {
            return Err(format!(
                "{} bytes is not a whole number of {}",
                bytes.len(),
                std::any::type_name::<T>()
            ));
        }
        let count = bytes.len() / size_of::<T>();
        let mut values = Vec::<T>::with_capacity(count);
        // SAFETY: the length is a whole number of T, T is plain data, and the
        // copy fills every byte before the length is set.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                values.as_mut_ptr().cast::<u8>(),
                bytes.len(),
            );
            values.set_len(count);
        }
        Ok(values)
    }

    /// A readable summary of one path, for logs and for telling the person what
    /// will come back.
    fn summarise(path: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> DisplayPath {
        // SAFETY: the union is read as the mode index, which is what the OS
        // fills in for a path.
        let mode_index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let (x, y, width, height) = modes.get(mode_index).map_or((0, 0, 0, 0), |mode| {
            // SAFETY: a path's source mode index points at a source mode.
            let source = unsafe { mode.Anonymous.sourceMode };
            (
                source.position.x,
                source.position.y,
                source.width,
                source.height,
            )
        });

        let refresh = path.targetInfo.refreshRate;
        DisplayPath {
            source_id: path.sourceInfo.id,
            target_id: path.targetInfo.id,
            active: path.flags & PATH_ACTIVE != 0,
            x,
            y,
            width,
            height,
            refresh_millihz: if refresh.Denominator == 0 {
                0
            } else {
                (u64::from(refresh.Numerator) * 1000 / u64::from(refresh.Denominator)) as u32
            },
        }
    }

    impl DisplayConfig for WindowsDisplayConfig {
        /// The paths that are scanning out.
        ///
        /// `QDC_ONLY_ACTIVE_PATHS`, not `QDC_ALL_PATHS`: the latter needs
        /// elevation, and the host must not. It is also all we need — a
        /// display that was connected but dark before the session is never
        /// turned on, so there is nothing to put back, and supplying only the
        /// active paths to `SetDisplayConfig` turns everything else off, which
        /// is exactly the "only the virtual display" step.
        fn capture(&self) -> Result<DisplayTopology, String> {
            // SAFETY: the buffers are sized by the OS's own answer, and the
            // counts are updated by the call to what it actually wrote.
            unsafe {
                let mut path_count = 0u32;
                let mut mode_count = 0u32;
                GetDisplayConfigBufferSizes(
                    QDC_ONLY_ACTIVE_PATHS,
                    &raw mut path_count,
                    &raw mut mode_count,
                )
                .ok()
                .map_err(|error| format!("size the display configuration: {error}"))?;

                let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
                let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &raw mut path_count,
                    paths.as_mut_ptr(),
                    &raw mut mode_count,
                    modes.as_mut_ptr(),
                    None,
                )
                .ok()
                .map_err(|error| format!("read the display configuration: {error}"))?;
                paths.truncate(path_count as usize);
                modes.truncate(mode_count as usize);

                Ok(DisplayTopology {
                    paths: paths.iter().map(|path| summarise(path, &modes)).collect(),
                    raw_paths: as_bytes(&paths),
                    raw_modes: as_bytes(&modes),
                })
            }
        }

        fn apply(&self, topology: &DisplayTopology) -> Result<(), String> {
            if topology.raw_paths.is_empty() {
                return Err("the saved topology has no paths to restore".to_string());
            }
            let paths: Vec<DISPLAYCONFIG_PATH_INFO> = from_bytes(&topology.raw_paths)?;
            let modes: Vec<DISPLAYCONFIG_MODE_INFO> = from_bytes(&topology.raw_modes)?;

            // SDC_ALLOW_CHANGES rather than an exact match: a display that was
            // unplugged while the session ran must not stop the rest from
            // coming back.
            // SAFETY: the arrays outlive the call and the counts are their
            // lengths.
            let result = unsafe {
                SetDisplayConfig(
                    Some(&paths),
                    Some(&modes),
                    SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES,
                )
            };
            WIN32_ERROR(result.cast_unsigned())
                .ok()
                .map_err(|error| format!("restore the display configuration: {error}"))
        }

        /// Supplies a one-path configuration, so the OS turns every other
        /// display off.
        ///
        /// The mode array is rebuilt to hold just this path's two modes, and
        /// the path's indices are rewritten to point at them: `SetDisplayConfig`
        /// wants the modes a path references to be in the array it is given,
        /// and the original array is indexed for the whole topology.
        fn isolate(&self, target_id: u32) -> Result<(), String> {
            let captured = self.capture()?;
            let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = from_bytes(&captured.raw_paths)?;
            let modes: Vec<DISPLAYCONFIG_MODE_INFO> = from_bytes(&captured.raw_modes)?;

            let index = paths
                .iter()
                .position(|path| path.targetInfo.id == target_id && path.flags & PATH_ACTIVE != 0)
                .ok_or_else(|| {
                    format!(
                        "target {target_id} is not scanning out, so it cannot be made the only display"
                    )
                })?;
            let mut only = paths.swap_remove(index);

            // SAFETY: the unions are read as the mode indices, which is what
            // the OS fills in for a path it returned.
            let (source_index, target_index) = unsafe {
                (
                    only.sourceInfo.Anonymous.modeInfoIdx as usize,
                    only.targetInfo.Anonymous.modeInfoIdx as usize,
                )
            };
            let source_mode = *modes.get(source_index).ok_or_else(|| {
                format!("target {target_id} points at source mode {source_index}, which is missing")
            })?;
            let target_mode = *modes.get(target_index).ok_or_else(|| {
                format!("target {target_id} points at target mode {target_index}, which is missing")
            })?;

            // Writing a union field is safe; reading one is what needs care.
            only.sourceInfo.Anonymous.modeInfoIdx = 0;
            only.targetInfo.Anonymous.modeInfoIdx = 1;

            // SAFETY: both arrays outlive the call and the counts are their
            // lengths.
            let result = unsafe {
                SetDisplayConfig(
                    Some(std::slice::from_ref(&only)),
                    Some(&[source_mode, target_mode]),
                    SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES,
                )
            };
            WIN32_ERROR(result.cast_unsigned())
                .ok()
                .map_err(|error| format!("make target {target_id} the only display: {error}"))
        }

        fn target_named(&self, name: &str) -> Result<Option<u32>, String> {
            let captured = self.capture()?;
            let paths: Vec<DISPLAYCONFIG_PATH_INFO> = from_bytes(&captured.raw_paths)?;

            for path in &paths {
                if path.flags & PATH_ACTIVE == 0 {
                    continue;
                }
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                        adapterId: path.targetInfo.adapterId,
                        id: path.targetInfo.id,
                    },
                    ..DISPLAYCONFIG_TARGET_DEVICE_NAME::default()
                };
                // SAFETY: the header names the target and the struct's size,
                // and the call fills the rest in.
                if unsafe { DisplayConfigGetDeviceInfo(&raw mut target.header) } != 0 {
                    continue;
                }
                if wide_to_string(&target.monitorFriendlyDeviceName).contains(name) {
                    return Ok(Some(path.targetInfo.id));
                }
            }
            Ok(None)
        }
    }
}

#[cfg(target_os = "windows")]
pub use windows_config::WindowsDisplayConfig;

/// Where the saved topology lives: `%LOCALAPPDATA%\OynaData\topology.json`,
/// beside the device identity, so it is per-user and writable without
/// elevation.
#[cfg(target_os = "windows")]
#[must_use]
pub fn default_store() -> TopologyStore {
    let base = std::env::var_os("LOCALAPPDATA")
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    TopologyStore::new(base.join("OynaData").join("topology.json"))
}

/// Puts back a topology a previous run left behind.
///
/// Called before the host does anything else, so a person whose screen went
/// dark with a crashed session is not looking at it while the host starts.
/// Logged rather than returned: a host that cannot restore must still start,
/// and the file stays for the next attempt.
#[cfg(target_os = "windows")]
pub fn recover_at_start() {
    let store = default_store();
    match recover(&WindowsDisplayConfig, &store) {
        Ok(true) => tracing::info!(
            path = %store.path().display(),
            "restored the display topology a previous run left behind"
        ),
        Ok(false) => {}
        Err(error) => tracing::warn!(
            %error,
            path = %store.path().display(),
            "could not restore the display topology; it will be retried at the next start"
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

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
            ..DisplayTopology::default()
        }
    }

    /// Records what was applied, and can be told to fail.
    #[derive(Debug, Default)]
    struct FakeConfig {
        current: RefCell<DisplayTopology>,
        applied: RefCell<Vec<DisplayTopology>>,
        /// Friendly names, as the OS would report them.
        names: RefCell<Vec<(u32, String)>>,
        fail_apply: bool,
        fail_isolate: bool,
    }

    impl FakeConfig {
        fn with(topology: DisplayTopology) -> Self {
            Self {
                current: RefCell::new(topology),
                ..Self::default()
            }
        }

        /// A fake the test keeps a handle on, because the guard takes ownership.
        fn shared(topology: DisplayTopology) -> Rc<Self> {
            Rc::new(Self::with(topology))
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

        fn isolate(&self, target_id: u32) -> Result<(), String> {
            if self.fail_isolate {
                return Err("the display is busy".to_string());
            }
            let only = self
                .current
                .borrow()
                .paths
                .iter()
                .find(|path| path.target_id == target_id && path.active)
                .cloned()
                .ok_or_else(|| format!("target {target_id} is not scanning out"))?;
            let isolated = DisplayTopology {
                paths: vec![only],
                ..DisplayTopology::default()
            };
            self.applied.borrow_mut().push(isolated.clone());
            *self.current.borrow_mut() = isolated;
            Ok(())
        }

        fn target_named(&self, name: &str) -> Result<Option<u32>, String> {
            let active: Vec<u32> = self
                .current
                .borrow()
                .active()
                .map(|path| path.target_id)
                .collect();
            Ok(self
                .names
                .borrow()
                .iter()
                .find(|(target_id, friendly)| active.contains(target_id) && friendly.contains(name))
                .map(|(target_id, _)| *target_id))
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
        let config = FakeConfig::shared(topology());

        let guard =
            TopologyGuard::begin(Rc::clone(&config), store.clone()).expect("the topology is saved");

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
        let config = FakeConfig::shared(topology());

        {
            let _guard = TopologyGuard::begin(Rc::clone(&config), store.clone())
                .expect("the topology is saved");
            // The session blanks the physical display.
            config
                .apply(&DisplayTopology {
                    paths: vec![path(9, true)],
                    ..DisplayTopology::default()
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
        let config = Rc::new(FakeConfig {
            fail_apply: true,
            ..FakeConfig::with(topology())
        });

        {
            let _guard = TopologyGuard::begin(Rc::clone(&config), store.clone())
                .expect("the topology is saved");
        }

        assert_eq!(
            store.load().expect("the file is readable"),
            Some(topology()),
            "a failed restore must be retried, not forgotten"
        );
    }

    #[test]
    fn isolating_leaves_only_the_chosen_display_scanning_out() {
        let (_directory, store) = store();
        let config = FakeConfig::shared(topology());

        let mut guard =
            TopologyGuard::begin(Rc::clone(&config), store.clone()).expect("the topology is saved");
        guard.isolate(101).expect("the display is isolated");

        let current = config.current.borrow().clone();
        assert_eq!(current.paths.len(), 1, "every other display is off");
        assert_eq!(current.paths[0].target_id, 101);
        assert!(
            current.paths[0].active,
            "the chosen display is scanning out"
        );
        assert_eq!(
            guard.saved(),
            &topology(),
            "the guard remembers the whole topology, not the isolated one"
        );
    }

    #[test]
    fn dropping_an_isolating_guard_brings_the_other_display_back() {
        let (_directory, store) = store();
        let config = FakeConfig::shared(topology());

        {
            let mut guard = TopologyGuard::begin(Rc::clone(&config), store.clone())
                .expect("the topology is saved");
            guard.isolate(101).expect("the display is isolated");
        }

        assert_eq!(
            config.current.borrow().clone(),
            topology(),
            "the session ends with the displays as they were"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "a clean end clears the file"
        );
    }

    #[test]
    fn an_isolation_that_fails_puts_the_topology_back_and_clears_the_file() {
        let (_directory, store) = store();
        let config = Rc::new(FakeConfig {
            fail_isolate: true,
            ..FakeConfig::with(topology())
        });

        let mut guard =
            TopologyGuard::begin(Rc::clone(&config), store.clone()).expect("the topology is saved");
        let error = guard.isolate(101).expect_err("the isolation fails");

        assert!(error.contains("busy"), "the reason is passed on: {error}");
        assert_eq!(
            config.current.borrow().clone(),
            topology(),
            "a session that never started must not leave a dark screen"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "nothing changed, so there is nothing to remember"
        );
    }

    #[test]
    fn isolating_a_display_that_is_not_scanning_out_is_an_error() {
        let (_directory, store) = store();
        let config = FakeConfig::shared(topology());

        let mut guard =
            TopologyGuard::begin(Rc::clone(&config), store.clone()).expect("the topology is saved");
        let error = guard
            .isolate(102)
            .expect_err("target 102 is connected but dark");

        assert!(
            error.contains("not scanning out"),
            "the reason names the problem: {error}"
        );
        assert_eq!(
            config.current.borrow().clone(),
            topology(),
            "nothing was changed"
        );
    }

    #[test]
    fn restoring_twice_applies_once() {
        let (_directory, store) = store();
        let config = FakeConfig::shared(topology());

        let mut guard =
            TopologyGuard::begin(Rc::clone(&config), store.clone()).expect("the topology is saved");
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
        let config = FakeConfig::shared(DisplayTopology {
            paths: vec![path(9, true)],
            ..DisplayTopology::default()
        });

        assert!(recover(&config, &store).expect("the restore works"));
        assert_eq!(config.applied(), [topology()]);
        assert_eq!(store.load().expect("the file is readable"), None);
    }

    #[test]
    fn recover_does_nothing_when_there_is_no_file() {
        let (_directory, store) = store();
        let config = FakeConfig::shared(topology());

        assert!(!recover(&config, &store).expect("nothing to do"));
        assert!(config.applied().is_empty(), "nothing was applied");
    }

    #[test]
    fn an_unreadable_file_is_discarded_rather_than_retried_forever() {
        let (_directory, store) = store();
        std::fs::write(store.path(), "{ this is not json").expect("the file is written");
        let config = FakeConfig::shared(topology());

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
        let config = FakeConfig::shared(topology());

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
            ..DisplayTopology::default()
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

    /// Reads the real display configuration.
    ///
    /// Ignored by default because it needs the interactive desktop: over SSH
    /// the process is in session 0, where `QueryDisplayConfig` fails with
    /// access denied. Run it from a terminal on the machine with
    /// `cargo test -p oyna-windows-host -- --ignored real_display`.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "needs the interactive desktop, not an SSH session"]
    fn the_real_display_configuration_is_readable() {
        let captured = WindowsDisplayConfig
            .capture()
            .expect("the display configuration is readable");

        assert!(
            !captured.paths.is_empty(),
            "a machine with a screen has at least one path"
        );
        assert!(!captured.raw_paths.is_empty(), "the raw paths are kept");
        assert!(!captured.raw_modes.is_empty(), "the raw modes are kept");
        assert!(
            captured.active().count() > 0,
            "at least one display is scanning out"
        );
        for path in captured.active() {
            assert!(path.width > 0, "a scanning-out display has a width");
            assert!(path.height > 0, "a scanning-out display has a height");
            assert!(
                path.refresh_millihz > 0,
                "a scanning-out display has a rate"
            );
            // Printed so a person running this can see what was read.
            println!(
                "source {} -> target {}: {}x{} at {}.{:03} Hz, desktop ({}, {})",
                path.source_id,
                path.target_id,
                path.width,
                path.height,
                path.refresh_millihz / 1000,
                path.refresh_millihz % 1000,
                path.x,
                path.y
            );
        }
        println!(
            "{} paths, {} bytes of path info, {} bytes of mode info",
            captured.paths.len(),
            captured.raw_paths.len(),
            captured.raw_modes.len()
        );
    }

    /// The crash path end to end: capture, write, read back, apply, clear.
    ///
    /// This is what a host that died mid-session leaves, and what the next
    /// start does about it. Ignored by default for the same two reasons as the
    /// round-trip below.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "needs the interactive desktop and touches the live displays"]
    fn the_crash_path_round_trips_through_the_file() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = TopologyStore::new(directory.path().join("topology.json"));
        let config = WindowsDisplayConfig;

        // What a session leaves behind if it dies before restoring.
        let captured = config
            .capture()
            .expect("the display configuration is readable");
        store.save(&captured).expect("the topology is saved");
        assert!(
            store.load().expect("the file is readable").is_some(),
            "the file is the promise that the screen comes back"
        );

        // The next start.
        assert!(
            recover(&config, &store).expect("the restore works"),
            "a leftover file is restored"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "a restore that worked clears the file"
        );
    }

    /// Isolates the display that is already the only one.
    ///
    /// A machine with a single screen is already in the state a session wants,
    /// so this changes nothing — but it does exercise the mode-index remapping
    /// against the real API, which is the part that cannot be tested with a
    /// fake. Ignored by default for the same two reasons as the round trip.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "needs the interactive desktop and touches the live displays"]
    fn isolating_the_only_display_changes_nothing() {
        let config = WindowsDisplayConfig;
        let captured = config
            .capture()
            .expect("the display configuration is readable");
        let active: Vec<_> = captured.active().collect();
        assert_eq!(
            active.len(),
            1,
            "this test assumes a single screen; it would blank the others"
        );
        let target_id = active[0].target_id;

        config
            .isolate(target_id)
            .expect("the only display can be isolated");

        let after = config
            .capture()
            .expect("the display configuration is still readable");
        let after_active: Vec<_> = after.active().collect();
        assert_eq!(after_active.len(), 1, "still one display");
        assert_eq!(after_active[0].target_id, target_id, "the same display");
        assert_eq!(
            after_active[0].width, active[0].width,
            "the mode did not change"
        );
        assert_eq!(
            after_active[0].height, active[0].height,
            "the mode did not change"
        );
        assert_eq!(
            after_active[0].refresh_millihz, active[0].refresh_millihz,
            "the rate did not change"
        );
    }

    /// Round-trips the real display configuration.
    ///
    /// Ignored by default for two reasons: it needs the interactive desktop,
    /// and it calls `SetDisplayConfig` on the machine's live displays. Run it
    /// with someone at the machine, with
    /// `cargo test -p oyna-windows-host -- --ignored real_display`.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "needs the interactive desktop and touches the live displays"]
    fn the_real_display_configuration_round_trips() {
        let config = WindowsDisplayConfig;
        let captured = config
            .capture()
            .expect("the display configuration is readable");

        // Applying what is already there must succeed and change nothing.
        config
            .apply(&captured)
            .expect("the same configuration applies");

        let after = config
            .capture()
            .expect("the display configuration is still readable");
        let before_active: Vec<_> = captured.active().collect();
        let after_active: Vec<_> = after.active().collect();
        assert_eq!(
            after_active.len(),
            before_active.len(),
            "no display appeared or vanished"
        );
        for (before, after) in before_active.iter().zip(after_active.iter()) {
            assert_eq!(after.width, before.width, "a display changed width");
            assert_eq!(after.height, before.height, "a display changed height");
            assert_eq!(
                after.refresh_millihz, before.refresh_millihz,
                "a display changed refresh"
            );
        }
    }
}
