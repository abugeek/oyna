//! The ViGEmBus virtual gamepad sink (Phase 3 plan 04 M2 and M3).
//!
//! Each pad a viewer attaches becomes an Xbox 360 controller on this PC that
//! every game sees, with rumble going back to the viewer. The engine owns slot
//! assignment ([`oyna_host_engine::PadSlots`]); this module only talks to the
//! driver.
//!
//! Why `vigem-client` rather than direct `DeviceIoControl`: the IOCTL set is
//! small but the struct layouts are not, and a wrong `XUSB_REPORT` offset is a
//! silent wrong button rather than an error. The crate is MIT, is the one
//! Moonlight-adjacent Rust projects use, and its `XButtons` constants are the
//! XInput bits the protocol already speaks.
//!
//! Targets are plugged lazily: a game never sees a pad nobody holds, and a
//! viewer that vanishes leaves no phantom controller behind.

// The driver probe reads the driver file's version resource, which is a Win32
// call with a safety argument written at the call site.
#![allow(unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;
use std::thread::JoinHandle;

use oyna_host_engine::{ControllerDriver, DriverProbe, GamepadSink, GamepadSource, RumbleCallback};
use oyna_protocol::gamepad::{GamepadState, MAX_PADS, PAD_GUIDE, PadKind};
use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

/// The Windows host's virtual pads.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsGamepads;

impl GamepadSource for WindowsGamepads {
    fn available(&self) -> bool {
        // The driver's presence is the whole answer, and it is asked once per
        // cast. Not cached: plan 04 M4 installs the driver mid-session and the
        // next cast must see it without an app restart.
        match Client::connect() {
            Ok(_) => true,
            Err(error) => {
                tracing::info!(%error, "ViGEmBus is not available; no virtual pads this session");
                false
            }
        }
    }

    fn driver(&self) -> ControllerDriver {
        probe_driver().classify()
    }

    fn open(&self, rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        match ViGEmSink::new(rumble) {
            Ok(sink) => Box::new(sink),
            Err(error) => {
                // The driver was there a moment ago and is not now. Refusing
                // every attach is the honest answer: the viewer is told the pad
                // is unavailable rather than being given one that does nothing.
                tracing::warn!(%error, "could not open the ViGEmBus connection");
                Box::new(oyna_host_engine::NoGamepadSink)
            }
        }
    }
}

/// Asks the driver whether it is there, and what version it is.
///
/// Presence is the answer that matters: the ViGEmBus device interface opens or
/// it does not. The version is read from the driver's own file so the shell can
/// say "ViGEmBus 1.22.0" rather than just "ready", and a version that cannot be
/// read is left empty rather than turning a working driver into a broken one.
fn probe_driver() -> DriverProbe {
    match Client::connect() {
        Ok(_) => DriverProbe {
            device_present: true,
            version: driver_file_version(),
            error: None,
        },
        Err(error) => {
            // `Client::connect` fails the same way for "no such device" and for
            // "the device is there but would not open", so the error text is
            // kept: the shell shows it instead of offering an install that
            // cannot help.
            let missing = matches!(error, vigem_client::Error::BusNotFound);
            DriverProbe {
                device_present: false,
                version: None,
                error: (!missing).then(|| error.to_string()),
            }
        }
    }
}

/// The ViGEmBus driver's file version, as `major.minor.build.revision`.
///
/// Read from the driver's own `.sys` rather than from the device, because the
/// device interface does not expose a version. `None` when the file is not
/// where the installer puts it or its version resource cannot be read.
fn driver_file_version() -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };

    let system_root = std::env::var_os("SystemRoot")?;
    let path = std::path::Path::new(&system_root)
        .join("System32")
        .join("drivers")
        .join("ViGEmBus.sys");
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is NUL-terminated and outlives every call below; the
    // buffer is sized by the API itself and only read after it reports a
    // successful fill.
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &raw mut handle);
        if size == 0 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buffer.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut length = 0u32;
        // The root block is the fixed file info: no language or code page to
        // guess at, which is what makes this work on any Windows locale.
        let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
        if VerQueryValueW(
            buffer.as_ptr().cast(),
            root.as_ptr(),
            &raw mut info,
            &raw mut length,
        ) == 0
            || info.is_null()
            || (length as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let fixed = &*info.cast::<VS_FIXEDFILEINFO>();
        Some(format!(
            "{}.{}.{}.{}",
            fixed.dwFileVersionMS >> 16,
            fixed.dwFileVersionMS & 0xffff,
            fixed.dwFileVersionLS >> 16,
            fixed.dwFileVersionLS & 0xffff
        ))
    }
}

/// One attached pad.
struct Slot {
    target: Xbox360Wired<Client>,
    /// The last report sent. A viewer repeats its snapshot every 50 ms as a
    /// keep-alive, and an IOCTL per keep-alive is a syscall per keep-alive for
    /// no change in what the game sees.
    last: XGamepad,
    /// The thread reading rumble the game asked for, joined on detach.
    rumble: Option<JoinHandle<()>>,
}

/// The ViGEmBus connection and the pads on it.
struct ViGEmSink {
    /// The bus connection. Each target takes a clone, because
    /// `Xbox360Wired::new` owns its client.
    client: Client,
    rumble: RumbleCallback,
    slots: [Option<Slot>; MAX_PADS as usize],
}

impl ViGEmSink {
    fn new(rumble: RumbleCallback) -> Result<Self, vigem_client::Error> {
        Ok(Self {
            client: Client::connect()?,
            rumble,
            slots: std::array::from_fn(|_| None),
        })
    }
}

impl GamepadSink for ViGEmSink {
    fn attach(&mut self, slot: u8, _kind: PadKind, name: &str) -> bool {
        let index = usize::from(slot);
        if index >= self.slots.len() {
            return false;
        }
        if self.slots[index].is_some() {
            // A resume re-attaches the same slot; it already has its pad.
            return true;
        }
        // G5: every kind becomes an Xbox 360 pad. A DualSense or a Switch Pro
        // still works, because the viewer's own mapping has already put its
        // buttons in the Xbox layout (plan 05 M1).
        let client = match self.client.try_clone() {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!(%error, slot, "could not clone the ViGEmBus connection");
                return false;
            }
        };
        let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        if let Err(error) = target.plugin() {
            tracing::warn!(%error, slot, "could not plug a virtual pad");
            return false;
        }
        if let Err(error) = target.wait_ready() {
            tracing::warn!(%error, slot, "the virtual pad never became ready");
            let _ = target.unplug();
            return false;
        }
        let rumble = Arc::clone(&self.rumble);
        let rumble_thread = match target.request_notification() {
            Ok(request) => Some(request.spawn_thread(move |_, notification| {
                // The driver reports 0..=255 per motor; the protocol carries
                // 0..=65535, so `v * 257` maps the ends exactly.
                rumble(
                    slot,
                    u16::from(notification.large_motor) * 257,
                    u16::from(notification.small_motor) * 257,
                );
            })),
            Err(error) => {
                // A pad without rumble is still a pad; the viewer just never
                // feels anything. Logged rather than refused.
                tracing::warn!(%error, slot, "no rumble notification for this pad");
                None
            }
        };
        tracing::info!(slot, name, "virtual pad plugged");
        self.slots[index] = Some(Slot {
            target,
            last: XGamepad::default(),
            rumble: rumble_thread,
        });
        true
    }

    fn update(&mut self, slot: u8, state: &GamepadState) {
        let index = usize::from(slot);
        if index >= self.slots.len() {
            return;
        }
        let Some(entry) = self.slots[index].as_mut() else {
            return;
        };
        let report = report_for(state);
        if report == entry.last {
            return;
        }
        match entry.target.update(&report) {
            Ok(()) => entry.last = report,
            // A target that is not ready yet drops the first few reports; the
            // next snapshot is 4 ms away, so this is not worth a log line.
            Err(vigem_client::Error::TargetNotReady) => {}
            Err(error) => {
                tracing::debug!(%error, slot, "virtual pad update failed");
            }
        }
    }

    fn detach(&mut self, slot: u8) {
        let index = usize::from(slot);
        if index >= self.slots.len() {
            return;
        }
        let Some(mut entry) = self.slots[index].take() else {
            return;
        };
        // Unplug first: the driver aborts the pending notification request,
        // which is what lets the rumble thread's blocking poll return and the
        // join below finish.
        let unplugged = entry.target.unplug().is_ok();
        drop(entry.target);
        if unplugged && let Some(thread) = entry.rumble.take() {
            let _ = thread.join();
        }
        tracing::info!(slot, "virtual pad unplugged");
    }
}

/// The XInput report for one protocol snapshot.
///
/// The protocol's button bits 0..=0x0200 and 0x1000..=0x8000 are the XInput
/// bits, so the low half passes through; `PAD_GUIDE` is bit 16 in the protocol
/// and 0x0400 in XInput. `PAD_SHARE` and the paddles have no Xbox 360
/// equivalent and are dropped.
fn report_for(state: &GamepadState) -> XGamepad {
    let mut raw = ((state.buttons & 0x03ff) | (state.buttons & 0xf000)) as u16;
    if state.buttons & PAD_GUIDE != 0 {
        raw |= XButtons::GUIDE;
    }
    XGamepad {
        buttons: XButtons(raw),
        // 0..=65535 to 0..=255; 65535 / 257 is exactly 255.
        left_trigger: (state.left_trigger / 257) as u8,
        right_trigger: (state.right_trigger / 257) as u8,
        // Both sides are -32768..=32767 with up positive, so no flip.
        thumb_lx: state.left_stick_x,
        thumb_ly: state.left_stick_y,
        thumb_rx: state.right_stick_x,
        thumb_ry: state.right_stick_y,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::gamepad::{
        PAD_A, PAD_B, PAD_BACK, PAD_DPAD_UP, PAD_LEFT_SHOULDER, PAD_LEFT_THUMB, PAD_PADDLE_1,
        PAD_RIGHT_SHOULDER, PAD_SHARE, PAD_START, PAD_X, PAD_Y,
    };

    fn state(buttons: u32) -> GamepadState {
        GamepadState {
            buttons,
            ..GamepadState::neutral(0)
        }
    }

    #[test]
    fn every_protocol_button_lands_on_its_xinput_bit() {
        // The protocol's low bits are the XInput bits by construction; this
        // pins that, because a shell that sent a different layout would press
        // the wrong button in every game.
        for (protocol, xinput) in [
            (PAD_DPAD_UP, XButtons::UP),
            (PAD_START, XButtons::START),
            (PAD_BACK, XButtons::BACK),
            (PAD_LEFT_THUMB, XButtons::LTHUMB),
            (PAD_LEFT_SHOULDER, XButtons::LB),
            (PAD_RIGHT_SHOULDER, XButtons::RB),
            (PAD_A, XButtons::A),
            (PAD_B, XButtons::B),
            (PAD_X, XButtons::X),
            (PAD_Y, XButtons::Y),
        ] {
            assert_eq!(
                report_for(&state(protocol)).buttons.raw,
                xinput,
                "{protocol:#x} must be {xinput:#x}"
            );
        }
    }

    #[test]
    fn the_guide_button_moves_to_its_own_bit() {
        assert_eq!(report_for(&state(PAD_GUIDE)).buttons.raw, XButtons::GUIDE);
        // And it does not disturb the face buttons beside it.
        assert_eq!(
            report_for(&state(PAD_GUIDE | PAD_A)).buttons.raw,
            XButtons::GUIDE | XButtons::A
        );
    }

    #[test]
    fn buttons_with_no_xbox_360_equivalent_are_dropped() {
        // Share and the paddles exist on newer pads; an Xbox 360 pad has no
        // bit for them, and inventing one would press something else.
        assert_eq!(report_for(&state(PAD_SHARE | PAD_PADDLE_1)).buttons.raw, 0);
    }

    #[test]
    fn a_trigger_maps_the_ends_exactly() {
        let mut full = state(0);
        full.left_trigger = u16::MAX;
        full.right_trigger = 0;
        let report = report_for(&full);
        assert_eq!(report.left_trigger, 255);
        assert_eq!(report.right_trigger, 0);

        let mut half = state(0);
        half.left_trigger = 32_767;
        assert_eq!(report_for(&half).left_trigger, 127);
    }

    #[test]
    fn a_stick_passes_through_with_up_still_up() {
        let mut pushed = state(0);
        pushed.left_stick_x = -32_768;
        pushed.left_stick_y = 32_767;
        pushed.right_stick_x = 12_345;
        pushed.right_stick_y = -12_345;
        let report = report_for(&pushed);
        assert_eq!(report.thumb_lx, -32_768);
        assert_eq!(report.thumb_ly, 32_767, "up must stay positive");
        assert_eq!(report.thumb_rx, 12_345);
        assert_eq!(report.thumb_ry, -12_345);
    }

    #[test]
    fn a_neutral_snapshot_is_a_neutral_report() {
        assert_eq!(report_for(&GamepadState::neutral(0)), XGamepad::default());
    }
}
