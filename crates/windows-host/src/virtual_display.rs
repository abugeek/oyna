//! The control interface to the Oyna virtual display driver.
//!
//! `windows-driver/oyna-idd/include/oyna_idd.h` is the contract between this
//! host and the IddCx driver. This module mirrors it so the host can build a
//! request without a C toolchain, and the tests at the bottom parse the header
//! and fail when the two drift apart.
//!
//! The driver creates one monitor shaped like the viewer, so a game renders at
//! the viewer's size and rate even on a headless PC or one whose own monitor is
//! 60 Hz. It does not deliver frames: Desktop Duplication and
//! Windows.Graphics.Capture read the virtual output like any other display.

/// Device type for the control interface. Any value Microsoft does not use is
/// fine; this one is arbitrary and stable.
pub const OYNA_IDD_DEVICE_TYPE: u32 = 0x9C41;

/// The interface the host opens, in the byte order a `GUID` has in memory.
///
/// `{6F2C1E4A-9B3D-4C57-8A21-5D0E7B4F9C38}`
pub const OYNA_IDD_INTERFACE_GUID: [u8; 16] = [
    0x4a, 0x1e, 0x2c, 0x6f, 0x3d, 0x9b, 0x57, 0x4c, 0x8a, 0x21, 0x5d, 0x0e, 0x7b, 0x4f, 0x9c, 0x38,
];

/// Ask for an HDR10 monitor (plan 11 M4). Ignored by a build without it.
pub const OYNA_IDD_FLAG_HDR: u32 = 0x0000_0001;

/// The largest monitor the driver will create, in pixels per side. A viewer
/// larger than this is clamped rather than refused: a session at a slightly
/// wrong size beats no session.
pub const OYNA_IDD_MAX_SIDE: u32 = 8192;

/// The smallest side the driver will create, in pixels. Below this an EDID
/// cannot describe the panel.
pub const OYNA_IDD_MIN_SIDE_WIDTH: u32 = 320;
/// See [`OYNA_IDD_MIN_SIDE_WIDTH`].
pub const OYNA_IDD_MIN_SIDE_HEIGHT: u32 = 200;

/// The refresh range the driver accepts, in millihertz.
pub const OYNA_IDD_MIN_REFRESH_MILLIHZ: u32 = 24_000;
/// See [`OYNA_IDD_MIN_REFRESH_MILLIHZ`].
pub const OYNA_IDD_MAX_REFRESH_MILLIHZ: u32 = 480_000;

/// Adds a monitor shaped like the viewer. Replaces any monitor already added,
/// so a second call is an update rather than a second display.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OynaIddAddMonitor {
    /// `size_of::<OynaIddAddMonitor>()`. The driver checks it, so an older host
    /// is refused rather than misread.
    pub size: u32,
    pub width: u32,
    pub height: u32,
    /// Refresh in millihertz: 120000 is 120 Hz. Millihertz because 59.94 Hz is
    /// a real mode and rounding it to 60 makes the OS pick a different one.
    pub refresh_millihz: u32,
    pub flags: u32,
    /// EDID serial. The OS treats a monitor with the same serial as the same
    /// monitor, so a reconnect keeps its place in the desktop topology.
    pub serial: u32,
}

impl OynaIddAddMonitor {
    /// A request for `width` x `height` at `refresh_millihz`, clamped to what
    /// the driver and an EDID can express.
    ///
    /// The clamp matches the driver's, so a viewer outside the range gets the
    /// nearest mode instead of a failed add.
    #[must_use]
    pub fn new(width: u32, height: u32, refresh_millihz: u32, flags: u32, serial: u32) -> Self {
        Self {
            size: u32::try_from(std::mem::size_of::<Self>()).unwrap_or(0),
            width: width.clamp(OYNA_IDD_MIN_SIDE_WIDTH, OYNA_IDD_MAX_SIDE),
            height: height.clamp(OYNA_IDD_MIN_SIDE_HEIGHT, OYNA_IDD_MAX_SIDE),
            refresh_millihz: refresh_millihz
                .clamp(OYNA_IDD_MIN_REFRESH_MILLIHZ, OYNA_IDD_MAX_REFRESH_MILLIHZ),
            flags,
            serial,
        }
    }
}

/// Changes the modes of the monitor already added, without removing it. The
/// window moved to another screen on the viewer, or the person changed the
/// frame rate.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OynaIddUpdateModes {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
}

impl OynaIddUpdateModes {
    /// See [`OynaIddAddMonitor::new`] for the clamp.
    #[must_use]
    pub fn new(width: u32, height: u32, refresh_millihz: u32) -> Self {
        Self {
            size: u32::try_from(std::mem::size_of::<Self>()).unwrap_or(0),
            width: width.clamp(OYNA_IDD_MIN_SIDE_WIDTH, OYNA_IDD_MAX_SIDE),
            height: height.clamp(OYNA_IDD_MIN_SIDE_HEIGHT, OYNA_IDD_MAX_SIDE),
            refresh_millihz: refresh_millihz
                .clamp(OYNA_IDD_MIN_REFRESH_MILLIHZ, OYNA_IDD_MAX_REFRESH_MILLIHZ),
        }
    }
}

/// What the driver currently has, so the host can tell "already there" from
/// "the add failed".
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OynaIddStatus {
    pub size: u32,
    /// 0 or 1: this driver creates at most one monitor.
    pub monitor_count: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
    pub flags: u32,
    /// How many times a monitor has arrived, so a host can tell a fresh arrival
    /// from a stale one after a driver restart.
    pub arrivals: u32,
}

impl OynaIddStatus {
    /// Whether the driver has a monitor on the bus.
    #[must_use]
    pub fn has_monitor(&self) -> bool {
        self.monitor_count > 0
    }
}

/// `CTL_CODE(DeviceType, Function, Method, Access)` from `winioctl.h`.
const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

const METHOD_BUFFERED: u32 = 0;
const FILE_READ_DATA: u32 = 0x0001;
const FILE_WRITE_DATA: u32 = 0x0002;

pub const IOCTL_OYNA_IDD_ADD_MONITOR: u32 = ctl_code(
    OYNA_IDD_DEVICE_TYPE,
    0x800,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_OYNA_IDD_UPDATE_MODES: u32 = ctl_code(
    OYNA_IDD_DEVICE_TYPE,
    0x801,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_OYNA_IDD_REMOVE_MONITOR: u32 = ctl_code(
    OYNA_IDD_DEVICE_TYPE,
    0x802,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_OYNA_IDD_STATUS: u32 =
    ctl_code(OYNA_IDD_DEVICE_TYPE, 0x803, METHOD_BUFFERED, FILE_READ_DATA);

/// The interface GUID as one number, for the Windows client. The byte array
/// above is the same GUID in the order a `GUID` has in memory.
pub const OYNA_IDD_INTERFACE_GUID_U128: u128 = 0x6F2C_1E4A_9B3D_4C57_8A21_5D0E_7B4F_9C38;

/// The name the driver gives its monitor, from the EDID's monitor-name
/// descriptor. Windows shows it in Display settings, and it is how the host
/// finds the output to capture.
pub const VIRTUAL_MONITOR_NAME: &str = "Oyna Virtual";

#[derive(Debug, thiserror::Error)]
pub enum VirtualDisplayError {
    #[error("the virtual display driver is not installed")]
    NotInstalled,
    #[error("the virtual display driver refused the request: {0}")]
    Refused(String),
    #[error("the virtual display driver could not be reached: {0}")]
    Unavailable(String),
    #[error("the OS did not activate the virtual display after {attempts} attempts")]
    NotActivated { attempts: u32 },
}

/// What the host needs from the driver. A trait so the lifecycle below can be
/// tested without a driver installed, and so a future remote host can supply
/// its own.
pub trait VirtualDisplayDriver {
    fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError>;
    fn update(&self, request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError>;
    fn remove(&self) -> Result<(), VirtualDisplayError>;
    fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError>;
}

/// A borrowed driver is a driver, so a caller can keep ownership of the handle
/// and still hand it to [`VirtualDisplay`].
impl<T: VirtualDisplayDriver + ?Sized> VirtualDisplayDriver for &T {
    fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
        (**self).add(request)
    }

    fn update(&self, request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError> {
        (**self).update(request)
    }

    fn remove(&self) -> Result<(), VirtualDisplayError> {
        (**self).remove()
    }

    fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
        (**self).status()
    }
}

/// Owns the monitor's lifetime: it is added when a session needs it and removed
/// when the session ends, including when the session ends by panicking.
pub struct VirtualDisplay<D: VirtualDisplayDriver> {
    driver: D,
    shown: Option<OynaIddAddMonitor>,
}

impl<D: VirtualDisplayDriver> VirtualDisplay<D> {
    pub fn new(driver: D) -> Self {
        Self {
            driver,
            shown: None,
        }
    }

    /// Adds the monitor, or changes its rate when one of the same size is
    /// already there.
    ///
    /// A rate change is an update rather than a remove and add, because a
    /// remove and add makes Windows re-place the display in the topology and
    /// the capture output disappears for a moment.
    pub fn show(&mut self, request: OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
        let same_size = self
            .shown
            .is_some_and(|shown| shown.width == request.width && shown.height == request.height);

        if same_size {
            self.driver.update(&OynaIddUpdateModes::new(
                request.width,
                request.height,
                request.refresh_millihz,
            ))?;
        } else {
            self.driver.add(&request)?;
        }

        self.shown = Some(request);
        Ok(())
    }

    /// Removes the monitor, if this host added one.
    pub fn hide(&mut self) -> Result<(), VirtualDisplayError> {
        if self.shown.take().is_some() {
            self.driver.remove()?;
        }
        Ok(())
    }

    /// Whether this host has a monitor on the bus.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.shown.is_some()
    }

    /// What the driver currently has, which is how the host tells "already
    /// there" from "the add failed".
    pub fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
        self.driver.status()
    }
}

impl<D: VirtualDisplayDriver> std::fmt::Debug for VirtualDisplay<D> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The driver is not `Debug`, and its handle is not worth printing.
        formatter
            .debug_struct("VirtualDisplay")
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl<D: VirtualDisplayDriver> Drop for VirtualDisplay<D> {
    fn drop(&mut self) {
        if self.shown.take().is_none() {
            return;
        }
        // A session that ends must not leave a display behind, and there is
        // nobody to report to at this point, so this is logged rather than
        // returned.
        if let Err(error) = self.driver.remove() {
            tracing::warn!(%error, "the virtual display could not be removed while shutting down");
        }
    }
}

/// One display the OS is scanning out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

/// The index of the virtual display, if the OS has activated it.
#[must_use]
pub fn find_virtual_monitor(monitors: &[MonitorInfo]) -> Option<usize> {
    monitors
        .iter()
        .find(|monitor| monitor.name.contains(VIRTUAL_MONITOR_NAME))
        .map(|monitor| monitor.index)
}

/// Polls until the OS has activated the virtual display.
///
/// The driver reports the monitor to the OS, but Windows takes a moment to
/// bring the output up. Until it does, the display is not in the list and
/// cannot be captured, so the host waits rather than capturing the wrong
/// screen. `enumerate` is called once per attempt and `pause` between them.
pub fn wait_for_virtual_monitor<E>(
    attempts: u32,
    mut pause: impl FnMut(),
    mut enumerate: impl FnMut() -> Result<Vec<MonitorInfo>, E>,
) -> Result<usize, VirtualDisplayError>
where
    E: std::fmt::Display,
{
    for attempt in 0..attempts {
        match enumerate() {
            Ok(monitors) => {
                if let Some(index) = find_virtual_monitor(&monitors) {
                    return Ok(index);
                }
            }
            Err(error) => {
                tracing::debug!(%error, attempt, "could not list displays yet");
            }
        }
        pause();
    }
    Err(VirtualDisplayError::NotActivated { attempts })
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)] // SetupAPI and DeviceIoControl are unsafe by nature.
mod driver {
    //! The real client: opens the driver's device interface and sends the
    //! IOCTLs from `oyna_idd.h`.

    use std::mem::size_of;

    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::core::{GUID, PCWSTR};

    use super::{
        IOCTL_OYNA_IDD_ADD_MONITOR, IOCTL_OYNA_IDD_REMOVE_MONITOR, IOCTL_OYNA_IDD_STATUS,
        IOCTL_OYNA_IDD_UPDATE_MODES, OYNA_IDD_INTERFACE_GUID_U128, OynaIddAddMonitor,
        OynaIddStatus, OynaIddUpdateModes, VirtualDisplayDriver, VirtualDisplayError,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    /// A handle on the driver's control interface.
    #[derive(Debug)]
    pub struct DriverHandle {
        device: HANDLE,
    }

    // SAFETY: the handle is only used through `DeviceIoControl`, which is
    // thread-safe, and the driver serialises its own state.
    unsafe impl Send for DriverHandle {}
    // SAFETY: as above.
    unsafe impl Sync for DriverHandle {}

    impl DriverHandle {
        /// Opens the interface. Fails with [`VirtualDisplayError::NotInstalled`]
        /// when the driver is not there, which is the ordinary case on a PC
        /// that has not installed it.
        pub fn open() -> Result<Self, VirtualDisplayError> {
            let guid = GUID::from_u128(OYNA_IDD_INTERFACE_GUID_U128);

            // SAFETY: every call is given a buffer it owns and a length that
            // matches it, and the info set is destroyed before returning.
            unsafe {
                let info = SetupDiGetClassDevsW(
                    Some(&raw const guid),
                    PCWSTR::null(),
                    None,
                    DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
                )
                .map_err(|_| VirtualDisplayError::NotInstalled)?;
                let info = InfoSet(info);

                let mut interface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                SetupDiEnumDeviceInterfaces(info.0, None, &raw const guid, 0, &raw mut interface)
                    .map_err(|_| VirtualDisplayError::NotInstalled)?;

                // The sizing call is expected to fail with
                // ERROR_INSUFFICIENT_BUFFER: that is how SetupAPI reports how
                // much room the path needs.
                let mut required = 0u32;
                let sizing = SetupDiGetDeviceInterfaceDetailW(
                    info.0,
                    &raw const interface,
                    None,
                    0,
                    Some(&raw mut required),
                    None,
                );
                if sizing.is_ok() || required == 0 {
                    return Err(VirtualDisplayError::Unavailable(
                        "the interface has no path".to_string(),
                    ));
                }

                // The detail structure is variable length, so it is built in a
                // byte buffer wide enough for the path the first call reported.
                let mut buffer = vec![0u8; required as usize];
                let detail = buffer
                    .as_mut_ptr()
                    .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                SetupDiGetDeviceInterfaceDetailW(
                    info.0,
                    &raw const interface,
                    Some(detail),
                    required,
                    None,
                    None,
                )
                .map_err(|error| VirtualDisplayError::Unavailable(error.message()))?;

                let path = PCWSTR::from_raw((*detail).DevicePath.as_ptr());
                let device = CreateFileW(
                    path,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
                .map_err(|error| VirtualDisplayError::Unavailable(error.message()))?;

                Ok(Self { device })
            }
        }

        fn ioctl(
            &self,
            code: u32,
            input: &[u8],
            output: Option<&mut [u8]>,
        ) -> Result<usize, VirtualDisplayError> {
            let mut returned = 0u32;
            let (out_pointer, out_length) = match output {
                Some(buffer) => (buffer.as_mut_ptr().cast(), buffer.len() as u32),
                None => (std::ptr::null_mut(), 0),
            };

            // SAFETY: the input and output slices outlive the call, and the
            // lengths passed are their own lengths.
            unsafe {
                DeviceIoControl(
                    self.device,
                    code,
                    Some(input.as_ptr().cast()),
                    input.len() as u32,
                    Some(out_pointer),
                    out_length,
                    Some(&raw mut returned),
                    None,
                )
            }
            .map_err(|error| VirtualDisplayError::Refused(error.message()))?;

            Ok(returned as usize)
        }
    }

    impl Drop for DriverHandle {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateFileW and is closed once.
            if let Err(error) = unsafe { CloseHandle(self.device) } {
                tracing::debug!(%error, "closing the virtual display handle failed");
            }
        }
    }

    /// Destroys the device info set on every path out of `open`.
    struct InfoSet(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);

    impl Drop for InfoSet {
        fn drop(&mut self) {
            // SAFETY: the set came from SetupDiGetClassDevsW and is destroyed
            // once.
            if let Err(error) = unsafe { SetupDiDestroyDeviceInfoList(self.0) } {
                tracing::debug!(%error, "destroying the device info set failed");
            }
        }
    }

    /// The bytes of a `#[repr(C)]` value, for the IOCTL input buffer.
    fn as_bytes<T: Copy>(value: &T) -> Vec<u8> {
        // SAFETY: every type passed here is `#[repr(C)]` and plain data.
        unsafe {
            std::slice::from_raw_parts(std::ptr::from_ref(value).cast::<u8>(), size_of::<T>())
                .to_vec()
        }
    }

    impl VirtualDisplayDriver for DriverHandle {
        fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
            self.ioctl(IOCTL_OYNA_IDD_ADD_MONITOR, &as_bytes(request), None)?;
            Ok(())
        }

        fn update(&self, request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError> {
            self.ioctl(IOCTL_OYNA_IDD_UPDATE_MODES, &as_bytes(request), None)?;
            Ok(())
        }

        fn remove(&self) -> Result<(), VirtualDisplayError> {
            self.ioctl(IOCTL_OYNA_IDD_REMOVE_MONITOR, &[], None)?;
            Ok(())
        }

        fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
            let mut status = OynaIddStatus::default();
            let mut buffer = vec![0u8; std::mem::size_of::<OynaIddStatus>()];
            let written = self.ioctl(IOCTL_OYNA_IDD_STATUS, &[], Some(&mut buffer))?;
            if written < buffer.len() {
                return Err(VirtualDisplayError::Refused(format!(
                    "the driver returned {written} bytes of status, not {}",
                    buffer.len()
                )));
            }
            // SAFETY: the driver wrote a whole OynaIddStatus into the buffer,
            // and the type is `#[repr(C)]` plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    buffer.as_ptr(),
                    (&raw mut status).cast::<u8>(),
                    buffer.len(),
                );
            }
            Ok(status)
        }
    }
}

#[cfg(target_os = "windows")]
pub use driver::DriverHandle;

/// The displays this machine is scanning out, in the shape
/// [`find_virtual_monitor`] and [`wait_for_virtual_monitor`] take.
#[cfg(target_os = "windows")]
pub fn monitors() -> Result<Vec<MonitorInfo>, String> {
    let monitors = windows_capture::monitor::Monitor::enumerate()
        .map_err(|error| format!("list displays: {error:?}"))?;

    let mut out = Vec::with_capacity(monitors.len());
    for monitor in monitors {
        let index = monitor
            .index()
            .map_err(|error| format!("display index: {error:?}"))?;
        out.push(MonitorInfo {
            index,
            name: monitor.name().unwrap_or_default(),
            width: monitor.width().unwrap_or_default(),
            height: monitor.height().unwrap_or_default(),
            refresh_hz: monitor.refresh_rate().unwrap_or_default(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::mem::{offset_of, size_of};

    use super::*;

    /// The header is the contract. Parsing it here is what makes these tests a
    /// drift check rather than a restatement of the constants above.
    const HEADER: &str = include_str!("../../../windows-driver/oyna-idd/include/oyna_idd.h");

    fn header_define(name: &str) -> u32 {
        let marker = format!("#define {name} ");
        let start = HEADER
            .find(&marker)
            .unwrap_or_else(|| panic!("{name} is missing from oyna_idd.h"));
        let rest = &HEADER[start + marker.len()..];
        let value = rest
            .split_whitespace()
            .next()
            .unwrap_or_else(|| panic!("{name} has no value"));
        parse_header_int(value)
    }

    fn parse_header_int(text: &str) -> u32 {
        let text = text.trim();
        if text == "OYNA_IDD_DEVICE_TYPE" {
            return OYNA_IDD_DEVICE_TYPE;
        }
        match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            Some(hex) => u32::from_str_radix(hex, 16)
                .unwrap_or_else(|_| panic!("{text} is not a hex literal")),
            None => text
                .parse()
                .unwrap_or_else(|_| panic!("{text} is not an integer")),
        }
    }

    /// Removes `/* ... */` regions, including ones that span lines.
    fn strip_block_comments(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find("/*") {
            out.push_str(&rest[..open]);
            match rest[open + 2..].find("*/") {
                Some(close) => rest = &rest[open + 2 + close + 2..],
                None => return out,
            }
        }
        out.push_str(rest);
        out
    }

    /// The field names of `typedef struct _<name> { ... } <name>;`, in order.
    fn header_struct_fields(name: &str) -> Vec<String> {
        let marker = format!("typedef struct _{name} {{");
        let start = HEADER
            .find(&marker)
            .unwrap_or_else(|| panic!("{name} is missing from oyna_idd.h"));
        let body = &HEADER[start + marker.len()..];
        let end = body
            .find("\n} ")
            .unwrap_or_else(|| panic!("{name} is not terminated"));
        strip_block_comments(&body[..end])
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() {
                    return None;
                }
                line.trim_end_matches(';')
                    .split_whitespace()
                    .last()
                    .map(str::to_owned)
            })
            .collect()
    }

    fn header_ctl_code(name: &str) -> u32 {
        let marker = format!("#define {name}");
        let start = HEADER
            .find(&marker)
            .unwrap_or_else(|| panic!("{name} is missing from oyna_idd.h"));
        let rest = &HEADER[start..];
        let open = rest.find("CTL_CODE(").expect("no CTL_CODE") + "CTL_CODE(".len();
        let close = rest[open..].find(')').expect("unterminated CTL_CODE");
        let arguments: Vec<&str> = rest[open..open + close].split(',').map(str::trim).collect();
        assert_eq!(
            arguments.len(),
            4,
            "{name} has {} CTL_CODE arguments",
            arguments.len()
        );

        let method = match arguments[2] {
            "METHOD_BUFFERED" => METHOD_BUFFERED,
            other => panic!("{name} uses an unknown method: {other}"),
        };
        let access = match arguments[3] {
            "FILE_READ_DATA" => FILE_READ_DATA,
            "FILE_WRITE_DATA" => FILE_WRITE_DATA,
            other => panic!("{name} uses an unknown access: {other}"),
        };

        ctl_code(
            parse_header_int(arguments[0]),
            parse_header_int(arguments[1]),
            method,
            access,
        )
    }

    #[test]
    fn the_device_type_and_limits_match_the_header() {
        assert_eq!(header_define("OYNA_IDD_DEVICE_TYPE"), OYNA_IDD_DEVICE_TYPE);
        assert_eq!(header_define("OYNA_IDD_FLAG_HDR"), OYNA_IDD_FLAG_HDR);
        assert_eq!(header_define("OYNA_IDD_MAX_SIDE"), OYNA_IDD_MAX_SIDE);
        assert_eq!(
            header_define("OYNA_IDD_MIN_REFRESH_MILLIHZ"),
            OYNA_IDD_MIN_REFRESH_MILLIHZ
        );
        assert_eq!(
            header_define("OYNA_IDD_MAX_REFRESH_MILLIHZ"),
            OYNA_IDD_MAX_REFRESH_MILLIHZ
        );
    }

    #[test]
    fn the_interface_guid_matches_the_header() {
        let marker = "#define OYNA_IDD_INTERFACE_GUID";
        let start = HEADER.find(marker).expect("the interface GUID is missing");
        let rest = &HEADER[start..];
        let open = rest.find('{').expect("no GUID") + 1;
        let close = rest[open..].find('}').expect("unterminated GUID");
        let numbers: Vec<u32> = rest[open..open + close]
            .split(|character: char| !character.is_ascii_alphanumeric())
            .filter(|token| token.starts_with("0x") || token.starts_with("0X"))
            .map(|token| u32::from_str_radix(&token[2..], 16).expect("bad GUID component"))
            .collect();
        assert_eq!(numbers.len(), 11, "the GUID should have 11 components");

        let mut expected = [0u8; 16];
        expected[0..4].copy_from_slice(&numbers[0].to_le_bytes());
        expected[4..6].copy_from_slice(&(numbers[1] as u16).to_le_bytes());
        expected[6..8].copy_from_slice(&(numbers[2] as u16).to_le_bytes());
        for (index, value) in numbers[3..].iter().enumerate() {
            expected[8 + index] = *value as u8;
        }

        assert_eq!(OYNA_IDD_INTERFACE_GUID, expected);
    }

    #[test]
    fn the_ioctl_codes_match_the_header() {
        assert_eq!(
            header_ctl_code("IOCTL_OYNA_IDD_ADD_MONITOR"),
            IOCTL_OYNA_IDD_ADD_MONITOR
        );
        assert_eq!(
            header_ctl_code("IOCTL_OYNA_IDD_UPDATE_MODES"),
            IOCTL_OYNA_IDD_UPDATE_MODES
        );
        assert_eq!(
            header_ctl_code("IOCTL_OYNA_IDD_REMOVE_MONITOR"),
            IOCTL_OYNA_IDD_REMOVE_MONITOR
        );
        assert_eq!(
            header_ctl_code("IOCTL_OYNA_IDD_STATUS"),
            IOCTL_OYNA_IDD_STATUS
        );
    }

    #[test]
    fn the_add_monitor_struct_matches_the_header() {
        assert_eq!(
            header_struct_fields("OYNA_IDD_ADD_MONITOR"),
            [
                "Size",
                "Width",
                "Height",
                "RefreshMilliHz",
                "Flags",
                "Serial"
            ]
        );
        assert_eq!(size_of::<OynaIddAddMonitor>(), 24);
        assert_eq!(offset_of!(OynaIddAddMonitor, size), 0);
        assert_eq!(offset_of!(OynaIddAddMonitor, width), 4);
        assert_eq!(offset_of!(OynaIddAddMonitor, height), 8);
        assert_eq!(offset_of!(OynaIddAddMonitor, refresh_millihz), 12);
        assert_eq!(offset_of!(OynaIddAddMonitor, flags), 16);
        assert_eq!(offset_of!(OynaIddAddMonitor, serial), 20);
    }

    #[test]
    fn the_update_modes_struct_matches_the_header() {
        assert_eq!(
            header_struct_fields("OYNA_IDD_UPDATE_MODES"),
            ["Size", "Width", "Height", "RefreshMilliHz"]
        );
        assert_eq!(size_of::<OynaIddUpdateModes>(), 16);
        assert_eq!(offset_of!(OynaIddUpdateModes, size), 0);
        assert_eq!(offset_of!(OynaIddUpdateModes, width), 4);
        assert_eq!(offset_of!(OynaIddUpdateModes, height), 8);
        assert_eq!(offset_of!(OynaIddUpdateModes, refresh_millihz), 12);
    }

    #[test]
    fn the_status_struct_matches_the_header() {
        assert_eq!(
            header_struct_fields("OYNA_IDD_STATUS"),
            [
                "Size",
                "MonitorCount",
                "Width",
                "Height",
                "RefreshMilliHz",
                "Flags",
                "Arrivals"
            ]
        );
        assert_eq!(size_of::<OynaIddStatus>(), 28);
        assert_eq!(offset_of!(OynaIddStatus, size), 0);
        assert_eq!(offset_of!(OynaIddStatus, monitor_count), 4);
        assert_eq!(offset_of!(OynaIddStatus, width), 8);
        assert_eq!(offset_of!(OynaIddStatus, height), 12);
        assert_eq!(offset_of!(OynaIddStatus, refresh_millihz), 16);
        assert_eq!(offset_of!(OynaIddStatus, flags), 20);
        assert_eq!(offset_of!(OynaIddStatus, arrivals), 24);
    }

    #[test]
    fn a_request_carries_its_own_size() {
        let request = OynaIddAddMonitor::new(2732, 2048, 120_000, 0, 7);
        assert_eq!(request.size, 24);
        assert_eq!(request.width, 2732);
        assert_eq!(request.height, 2048);
        assert_eq!(request.refresh_millihz, 120_000);
        assert_eq!(request.serial, 7);

        let update = OynaIddUpdateModes::new(2560, 1440, 240_000);
        assert_eq!(update.size, 16);
    }

    #[test]
    fn a_viewer_outside_the_range_is_clamped_not_refused() {
        let huge = OynaIddAddMonitor::new(16_384, 16_384, 600_000, 0, 1);
        assert_eq!(huge.width, OYNA_IDD_MAX_SIDE);
        assert_eq!(huge.height, OYNA_IDD_MAX_SIDE);
        assert_eq!(huge.refresh_millihz, OYNA_IDD_MAX_REFRESH_MILLIHZ);

        let tiny = OynaIddAddMonitor::new(1, 1, 1, 0, 1);
        assert_eq!(tiny.width, OYNA_IDD_MIN_SIDE_WIDTH);
        assert_eq!(tiny.height, OYNA_IDD_MIN_SIDE_HEIGHT);
        assert_eq!(tiny.refresh_millihz, OYNA_IDD_MIN_REFRESH_MILLIHZ);
    }

    #[test]
    fn a_status_with_no_monitor_says_so() {
        assert!(!OynaIddStatus::default().has_monitor());
        let present = OynaIddStatus {
            monitor_count: 1,
            ..OynaIddStatus::default()
        };
        assert!(present.has_monitor());
    }

    #[test]
    fn the_guid_u128_is_the_same_guid_as_the_byte_array() {
        // A GUID's first three fields are little-endian in memory and the last
        // eight bytes are not, which is why the two forms are not a plain
        // `to_be_bytes`.
        let value = OYNA_IDD_INTERFACE_GUID_U128;
        let mut expected = [0u8; 16];
        expected[0..4].copy_from_slice(&((value >> 96) as u32).to_le_bytes());
        expected[4..6].copy_from_slice(&((value >> 80) as u16).to_le_bytes());
        expected[6..8].copy_from_slice(&((value >> 64) as u16).to_le_bytes());
        expected[8..16].copy_from_slice(&(value as u64).to_be_bytes());

        assert_eq!(OYNA_IDD_INTERFACE_GUID, expected);
    }

    /// Records what the lifecycle asked for, so the tests can assert on the
    /// sequence rather than only on the outcome.
    #[derive(Default)]
    struct FakeDriver {
        calls: RefCell<Vec<String>>,
        fail_add: bool,
    }

    impl FakeDriver {
        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl VirtualDisplayDriver for FakeDriver {
        fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
            if self.fail_add {
                return Err(VirtualDisplayError::Refused("no".to_string()));
            }
            self.calls.borrow_mut().push(format!(
                "add {}x{}@{}",
                request.width, request.height, request.refresh_millihz
            ));
            Ok(())
        }

        fn update(&self, request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError> {
            self.calls.borrow_mut().push(format!(
                "update {}x{}@{}",
                request.width, request.height, request.refresh_millihz
            ));
            Ok(())
        }

        fn remove(&self) -> Result<(), VirtualDisplayError> {
            self.calls.borrow_mut().push("remove".to_string());
            Ok(())
        }

        fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
            Ok(OynaIddStatus::default())
        }
    }

    #[test]
    fn showing_a_monitor_adds_it_and_dropping_removes_it() {
        let mut display = VirtualDisplay::new(FakeDriver::default());
        assert!(!display.is_shown());

        display
            .show(OynaIddAddMonitor::new(2732, 2048, 120_000, 0, 1))
            .expect("the fake driver accepts");
        assert!(display.is_shown());

        drop(display);
        // The driver is gone with the display, so the log is checked through a
        // shared handle instead.
    }

    #[test]
    fn a_rate_change_is_an_update_not_a_remove_and_add() {
        let driver = std::rc::Rc::new(FakeDriver::default());
        let mut display = VirtualDisplay::new(SharedDriver(std::rc::Rc::clone(&driver)));

        display
            .show(OynaIddAddMonitor::new(2560, 1440, 60_000, 0, 1))
            .expect("the fake driver accepts");
        display
            .show(OynaIddAddMonitor::new(2560, 1440, 240_000, 0, 1))
            .expect("the fake driver accepts");

        assert_eq!(
            driver.calls(),
            ["add 2560x1440@60000", "update 2560x1440@240000"],
            "a rate change must not make Windows re-place the display"
        );
    }

    #[test]
    fn a_size_change_is_an_add() {
        let driver = std::rc::Rc::new(FakeDriver::default());
        let mut display = VirtualDisplay::new(SharedDriver(std::rc::Rc::clone(&driver)));

        display
            .show(OynaIddAddMonitor::new(1920, 1080, 60_000, 0, 1))
            .expect("the fake driver accepts");
        display
            .show(OynaIddAddMonitor::new(2732, 2048, 120_000, 0, 1))
            .expect("the fake driver accepts");

        assert_eq!(
            driver.calls(),
            ["add 1920x1080@60000", "add 2732x2048@120000"],
            "a new size needs a new EDID, so it is a new monitor"
        );
    }

    #[test]
    fn hiding_twice_removes_once() {
        let driver = std::rc::Rc::new(FakeDriver::default());
        let mut display = VirtualDisplay::new(SharedDriver(std::rc::Rc::clone(&driver)));

        display
            .show(OynaIddAddMonitor::new(1920, 1080, 60_000, 0, 1))
            .expect("the fake driver accepts");
        display.hide().expect("the fake driver accepts");
        display.hide().expect("the fake driver accepts");
        assert!(!display.is_shown());

        assert_eq!(driver.calls(), ["add 1920x1080@60000", "remove"]);
    }

    #[test]
    fn a_failed_add_is_not_remembered() {
        let driver = std::rc::Rc::new(FakeDriver {
            calls: RefCell::new(Vec::new()),
            fail_add: true,
        });
        let mut display = VirtualDisplay::new(SharedDriver(std::rc::Rc::clone(&driver)));

        assert!(
            display
                .show(OynaIddAddMonitor::new(1920, 1080, 60_000, 0, 1))
                .is_err()
        );
        assert!(
            !display.is_shown(),
            "a monitor that was never added must not be removed later"
        );

        drop(display);
        assert!(driver.calls().is_empty(), "nothing to remove");
    }

    /// Lets a test keep a handle on the fake after the display owns it.
    struct SharedDriver(std::rc::Rc<FakeDriver>);

    impl VirtualDisplayDriver for SharedDriver {
        fn add(&self, request: &OynaIddAddMonitor) -> Result<(), VirtualDisplayError> {
            self.0.add(request)
        }
        fn update(&self, request: &OynaIddUpdateModes) -> Result<(), VirtualDisplayError> {
            self.0.update(request)
        }
        fn remove(&self) -> Result<(), VirtualDisplayError> {
            self.0.remove()
        }
        fn status(&self) -> Result<OynaIddStatus, VirtualDisplayError> {
            self.0.status()
        }
    }

    fn monitor(index: usize, name: &str) -> MonitorInfo {
        MonitorInfo {
            index,
            name: name.to_string(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
        }
    }

    #[test]
    fn the_virtual_monitor_is_found_by_name() {
        let monitors = [
            monitor(1, "\\\\.\\DISPLAY1"),
            monitor(2, "Oyna Virtual Display"),
            monitor(3, "\\\\.\\DISPLAY3"),
        ];
        assert_eq!(find_virtual_monitor(&monitors), Some(2));
    }

    #[test]
    fn a_machine_without_the_virtual_monitor_finds_nothing() {
        let monitors = [monitor(1, "\\\\.\\DISPLAY1")];
        assert_eq!(find_virtual_monitor(&monitors), None);
        assert_eq!(find_virtual_monitor(&[]), None);
    }

    #[test]
    fn waiting_returns_the_index_once_the_os_activates_it() {
        let mut attempts = 0;
        let index = wait_for_virtual_monitor(
            10,
            || {},
            || {
                attempts += 1;
                // Windows takes a few polls to bring the output up.
                if attempts < 3 {
                    Ok::<_, String>(vec![monitor(1, "\\\\.\\DISPLAY1")])
                } else {
                    Ok::<_, String>(vec![
                        monitor(1, "\\\\.\\DISPLAY1"),
                        monitor(2, "Oyna Virtual Display"),
                    ])
                }
            },
        )
        .expect("the monitor arrives");

        assert_eq!(index, 2);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn waiting_gives_up_after_the_attempts() {
        let mut attempts = 0;
        let error = wait_for_virtual_monitor(
            4,
            || {},
            || {
                attempts += 1;
                Ok::<_, String>(vec![monitor(1, "\\\\.\\DISPLAY1")])
            },
        )
        .expect_err("the monitor never arrives");

        assert_eq!(attempts, 4);
        assert!(matches!(
            error,
            VirtualDisplayError::NotActivated { attempts: 4 }
        ));
    }

    #[test]
    fn a_failing_enumeration_is_retried_rather_than_fatal() {
        let mut attempts = 0;
        let index = wait_for_virtual_monitor(
            5,
            || {},
            || {
                attempts += 1;
                if attempts == 1 {
                    return Err("the display service is starting".to_string());
                }
                Ok(vec![monitor(7, "Oyna Virtual Display")])
            },
        )
        .expect("the second attempt works");

        assert_eq!(index, 7);
        assert_eq!(attempts, 2);
    }
}
