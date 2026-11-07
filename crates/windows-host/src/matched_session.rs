//!
//! A session that matches the viewer's screen.
//!
//! The host adds a virtual display at the viewer's size and rate, waits for
//! Windows to bring it up, and then makes it the only display that is scanning
//! out. The PC's own screen goes dark for the session, which is the point: the
//! game is necessarily on the display being captured, so nothing has to be
//! moved and no window has to be found.
//!
//! Both halves are undone when the session ends, in the order that never leaves
//! the machine with no display at all: the topology comes back first, then the
//! virtual display is removed.

use crate::topology::{DisplayConfig, TopologyGuard, TopologyStore};
use crate::virtual_display::{
    MonitorInfo, OynaIddAddMonitor, VIRTUAL_MONITOR_NAME, VirtualDisplay, VirtualDisplayDriver,
    VirtualDisplayError, wait_for_virtual_monitor,
};

#[derive(Debug, thiserror::Error)]
pub enum MatchedSessionError {
    #[error(transparent)]
    Display(#[from] VirtualDisplayError),
    #[error("the virtual display is not in the display topology: {0}")]
    NotInTopology(String),
    #[error("the display topology could not be changed: {0}")]
    Topology(String),
}

/// A running session whose only display is the one being captured.
///
/// Dropping it puts the machine back the way it was found.
pub struct MatchedSession<D: VirtualDisplayDriver, C: DisplayConfig> {
    /// Declared before `display` so it is dropped first: the physical display
    /// comes back before the virtual one goes away, so there is never a moment
    /// with nothing to draw on.
    guard: TopologyGuard<C>,
    display: VirtualDisplay<D>,
    monitor: usize,
    target_id: u32,
}

impl<D: VirtualDisplayDriver, C: DisplayConfig> MatchedSession<D, C> {
    /// Adds the virtual display, waits for Windows to activate it, and makes it
    /// the only display.
    ///
    /// `attempts` and `pause` are how long to wait for the OS: it takes a
    /// moment to bring a new output up, and capturing before it does would
    /// capture the wrong screen.
    pub fn start<E>(
        driver: D,
        config: C,
        store: TopologyStore,
        request: OynaIddAddMonitor,
        attempts: u32,
        mut pause: impl FnMut(),
        mut enumerate: impl FnMut() -> Result<Vec<MonitorInfo>, E>,
    ) -> Result<Self, MatchedSessionError>
    where
        E: std::fmt::Display,
    {
        // Saved before the virtual display exists, so the file describes the
        // machine as the person left it and the restore is exact.
        let mut guard =
            TopologyGuard::begin(config, store).map_err(MatchedSessionError::Topology)?;

        let mut display = VirtualDisplay::new(driver);
        display.show(request)?;

        let monitor = wait_for_virtual_monitor(attempts, &mut pause, &mut enumerate)?;
        let target_id = wait_for_target(attempts, &mut pause, || {
            guard.config().target_named(VIRTUAL_MONITOR_NAME)
        })?;

        guard
            .isolate(target_id)
            .map_err(MatchedSessionError::Topology)?;

        tracing::info!(
            monitor,
            target_id,
            width = request.width,
            height = request.height,
            refresh_millihz = request.refresh_millihz,
            "the virtual display is the only display for this session"
        );

        Ok(Self {
            guard,
            display,
            monitor,
            target_id,
        })
    }

    /// The monitor index the capture pipeline should read.
    #[must_use]
    pub fn monitor(&self) -> usize {
        self.monitor
    }

    /// The display the session is running on, as the OS numbers it.
    #[must_use]
    pub fn target_id(&self) -> u32 {
        self.target_id
    }

    /// The topology that will come back when the session ends.
    #[must_use]
    pub fn saved(&self) -> &crate::topology::DisplayTopology {
        self.guard.saved()
    }

    /// Puts the displays back now, rather than at the end of the scope.
    pub fn restore(&mut self) -> Result<(), String> {
        self.guard.restore()
    }

    /// The virtual display, for a rate change mid-session.
    pub fn display_mut(&mut self) -> &mut VirtualDisplay<D> {
        &mut self.display
    }
}

impl<D: VirtualDisplayDriver, C: DisplayConfig> std::fmt::Debug for MatchedSession<D, C> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MatchedSession")
            .field("monitor", &self.monitor)
            .field("target_id", &self.target_id)
            .finish_non_exhaustive()
    }
}

/// Polls until the OS reports the virtual display in the topology.
///
/// The display can appear in the monitor list a moment before the topology
/// catches up, so this waits on the topology rather than assuming the two
/// happen together.
fn wait_for_target(
    attempts: u32,
    mut pause: impl FnMut(),
    mut lookup: impl FnMut() -> Result<Option<u32>, String>,
) -> Result<u32, MatchedSessionError> {
    let mut last_error = None;
    for _ in 0..attempts {
        match lookup() {
            Ok(Some(target_id)) => return Ok(target_id),
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, "could not read the display topology yet");
                last_error = Some(error);
            }
        }
        pause();
    }

    Err(MatchedSessionError::NotInTopology(
        last_error.unwrap_or_else(|| {
            format!("{VIRTUAL_MONITOR_NAME} did not appear after {attempts} attempts")
        }),
    ))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::topology::{DisplayPath, DisplayTopology};
    use crate::virtual_display::{OynaIddStatus, OynaIddUpdateModes, VirtualDisplayError};

    const VIRTUAL_TARGET: u32 = 4355;
    const PHYSICAL_TARGET: u32 = 4352;

    fn request() -> OynaIddAddMonitor {
        OynaIddAddMonitor::new(2560, 1440, 300_002, 0, 1)
    }

    fn path(source_id: u32, target_id: u32) -> DisplayPath {
        DisplayPath {
            source_id,
            target_id,
            active: true,
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            refresh_millihz: 300_002,
        }
    }

    /// The machine before the session: one physical screen.
    fn physical_only() -> DisplayTopology {
        DisplayTopology {
            paths: vec![path(0, PHYSICAL_TARGET)],
            ..DisplayTopology::default()
        }
    }

    #[derive(Debug, Default)]
    struct FakeConfig {
        current: RefCell<DisplayTopology>,
        applied: RefCell<Vec<DisplayTopology>>,
        names: RefCell<Vec<(u32, String)>>,
    }

    impl FakeConfig {
        fn with(topology: DisplayTopology) -> Rc<Self> {
            Rc::new(Self {
                current: RefCell::new(topology),
                ..Self::default()
            })
        }

        fn active_targets(&self) -> Vec<u32> {
            self.current
                .borrow()
                .active()
                .map(|path| path.target_id)
                .collect()
        }

        /// The OS brings the display up once the driver has added it.
        fn plug_in(&self, target_id: u32) {
            self.current.borrow_mut().paths.push(path(1, target_id));
        }

        fn unplug(&self, target_id: u32) {
            self.current
                .borrow_mut()
                .paths
                .retain(|path| path.target_id != target_id);
        }
    }

    impl DisplayConfig for FakeConfig {
        fn capture(&self) -> Result<DisplayTopology, String> {
            Ok(self.current.borrow().clone())
        }

        fn apply(&self, topology: &DisplayTopology) -> Result<(), String> {
            self.applied.borrow_mut().push(topology.clone());
            *self.current.borrow_mut() = topology.clone();
            Ok(())
        }

        fn isolate(&self, target_id: u32) -> Result<(), String> {
            let only = self
                .current
                .borrow()
                .paths
                .iter()
                .find(|path| path.target_id == target_id && path.active)
                .cloned()
                .ok_or_else(|| format!("target {target_id} is not scanning out"))?;
            *self.current.borrow_mut() = DisplayTopology {
                paths: vec![only],
                ..DisplayTopology::default()
            };
            Ok(())
        }

        fn target_named(&self, name: &str) -> Result<Option<u32>, String> {
            let active = self.active_targets();
            Ok(self
                .names
                .borrow()
                .iter()
                .find(|(target_id, friendly)| active.contains(target_id) && friendly.contains(name))
                .map(|(target_id, _)| *target_id))
        }
    }

    /// A driver that records what it was asked to do, and — like the OS — brings
    /// the display up when it is added.
    #[derive(Debug, Default)]
    struct FakeDriver {
        added: RefCell<Vec<OynaIddAddMonitor>>,
        removed: RefCell<u32>,
        fail_add: bool,
        config: Option<Rc<FakeConfig>>,
    }

    impl FakeDriver {
        fn on(config: &Rc<FakeConfig>) -> Self {
            Self {
                config: Some(Rc::clone(config)),
                ..Self::default()
            }
        }
    }

    impl VirtualDisplayDriver for FakeDriver {
        fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
            if self.fail_add {
                return Err(VirtualDisplayError::Refused("no room".to_string()));
            }
            self.added.borrow_mut().push(*request);
            if let Some(config) = &self.config {
                config.plug_in(VIRTUAL_TARGET);
            }
            Ok(())
        }

        fn update(&self, _request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError> {
            Ok(())
        }

        fn remove(&self) -> Result<(), VirtualDisplayError> {
            *self.removed.borrow_mut() += 1;
            if let Some(config) = &self.config {
                config.unplug(VIRTUAL_TARGET);
            }
            Ok(())
        }

        fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
            Ok(OynaIddStatus::default())
        }
    }

    fn store() -> (tempfile::TempDir, TopologyStore) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = TopologyStore::new(directory.path().join("topology.json"));
        (directory, store)
    }

    fn physical_monitor() -> MonitorInfo {
        MonitorInfo {
            index: 0,
            name: "Generic PnP Monitor".to_string(),
            width: 2560,
            height: 1440,
            refresh_hz: 300,
        }
    }

    fn virtual_monitor() -> MonitorInfo {
        MonitorInfo {
            index: 1,
            name: VIRTUAL_MONITOR_NAME.to_string(),
            width: 2560,
            height: 1440,
            refresh_hz: 300,
        }
    }

    /// The OS brings the virtual display up on the second look.
    fn appears_second_time() -> impl FnMut() -> Result<Vec<MonitorInfo>, String> {
        let mut calls = 0;
        move || {
            calls += 1;
            if calls < 2 {
                Ok(vec![physical_monitor()])
            } else {
                Ok(vec![physical_monitor(), virtual_monitor()])
            }
        }
    }

    /// A config that knows the virtual display's friendly name.
    fn config_with_name() -> Rc<FakeConfig> {
        let config = FakeConfig::with(physical_only());
        config
            .names
            .borrow_mut()
            .push((VIRTUAL_TARGET, VIRTUAL_MONITOR_NAME.to_string()));
        config
    }

    #[test]
    fn a_matched_session_leaves_only_the_virtual_display() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        let session = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            5,
            || {},
            appears_second_time(),
        )
        .expect("the session starts");

        assert_eq!(
            session.monitor(),
            1,
            "the capture reads the virtual display"
        );
        assert_eq!(session.target_id(), VIRTUAL_TARGET);
        assert_eq!(
            config.active_targets(),
            [VIRTUAL_TARGET],
            "the PC's own screen is dark for the session"
        );
        assert_eq!(
            session.saved(),
            &physical_only(),
            "the guard remembers the machine as the person left it"
        );
    }

    #[test]
    fn the_topology_is_on_disk_before_the_screen_goes_dark() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        let _session = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            5,
            || {},
            appears_second_time(),
        )
        .expect("the session starts");

        assert_eq!(
            store.load().expect("the file is readable"),
            Some(physical_only()),
            "a host that dies now leaves a file the next start can restore"
        );
    }

    #[test]
    fn ending_the_session_brings_the_physical_display_back() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        {
            let _session = MatchedSession::start(
                &driver,
                Rc::clone(&config),
                store.clone(),
                request(),
                5,
                || {},
                appears_second_time(),
            )
            .expect("the session starts");
        }

        assert_eq!(
            config.active_targets(),
            [PHYSICAL_TARGET],
            "the PC's own screen comes back"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "a clean end clears the file"
        );
        assert_eq!(
            *driver.removed.borrow(),
            1,
            "the virtual display is removed once"
        );
    }

    #[test]
    fn a_display_that_never_appears_removes_the_monitor_it_added() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        let error = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            3,
            || {},
            || -> Result<Vec<MonitorInfo>, String> { Ok(vec![physical_monitor()]) },
        )
        .expect_err("the display never appears");

        assert!(
            matches!(error, MatchedSessionError::Display(_)),
            "the reason is the display, not the topology: {error}"
        );
        assert_eq!(
            *driver.removed.borrow(),
            1,
            "a session that never started must not leave a display behind"
        );
        assert_eq!(
            config.active_targets(),
            [PHYSICAL_TARGET],
            "the screen was never touched"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "nothing changed, so there is nothing to remember"
        );
    }

    #[test]
    fn a_display_that_is_not_in_the_topology_removes_the_monitor_it_added() {
        let (_directory, store) = store();
        let config = config_with_name();
        // The monitor list has it, but the driver never brings it up, so the
        // topology never names it.
        let driver = FakeDriver::default();

        let error = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            3,
            || {},
            appears_second_time(),
        )
        .expect_err("the topology never names the display");

        assert!(
            matches!(error, MatchedSessionError::NotInTopology(_)),
            "the reason is the topology: {error}"
        );
        assert_eq!(*driver.removed.borrow(), 1, "the display is removed");
        assert_eq!(
            config.active_targets(),
            [PHYSICAL_TARGET],
            "the topology was never changed"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "nothing changed, so there is nothing to remember"
        );
    }

    #[test]
    fn a_driver_that_refuses_the_monitor_changes_nothing() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver {
            fail_add: true,
            ..FakeDriver::on(&config)
        };

        let error = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            3,
            || {},
            appears_second_time(),
        )
        .expect_err("the driver refuses");

        assert!(
            matches!(error, MatchedSessionError::Display(_)),
            "the reason is the driver: {error}"
        );
        assert_eq!(
            *driver.removed.borrow(),
            0,
            "nothing was added, so nothing is removed"
        );
        assert_eq!(config.active_targets(), [PHYSICAL_TARGET]);
    }

    #[test]
    fn the_requested_mode_is_what_the_driver_is_asked_for() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        let _session = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            5,
            || {},
            appears_second_time(),
        )
        .expect("the session starts");

        assert_eq!(
            driver.added.borrow().as_slice(),
            [request()],
            "the viewer's size and rate are what the display is created at"
        );
    }

    #[test]
    fn restoring_early_puts_the_displays_back_before_the_session_ends() {
        let (_directory, store) = store();
        let config = config_with_name();
        let driver = FakeDriver::on(&config);

        let mut session = MatchedSession::start(
            &driver,
            Rc::clone(&config),
            store.clone(),
            request(),
            5,
            || {},
            appears_second_time(),
        )
        .expect("the session starts");

        session.restore().expect("the displays come back");

        assert_eq!(
            config.active_targets(),
            [PHYSICAL_TARGET],
            "the screen is back while the session is still running"
        );
        assert_eq!(
            store.load().expect("the file is readable"),
            None,
            "the file is cleared as soon as the restore worked"
        );
    }
}
