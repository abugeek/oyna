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

#[cfg(test)]
mod tests {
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
}
