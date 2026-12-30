//! The operating-system boundary: one trait per backend, one implementation
//! per platform.
//!
//! Capture and encode are deliberately one backend. A hardware encoder wants
//! the captured surface directly (a D3D11 texture or an `IOSurface`), so the
//! platform hands [`FrameSink`] already-encoded bytes and never hands the
//! engine pixels.
//!
//! Everything the engine needs from a platform arrives in one [`Backends`]
//! value at startup, so a backend cannot be swapped mid-session and no trait
//! object is created per frame.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use oyna_transport::codec::CodecSet;
use tokio::sync::mpsc;

use crate::observer::HostObserver;
use crate::power::SessionPower;
use crate::prompter::HostPrompter;

/// One display the host can capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayInfo {
    /// The index the viewer's `--monitor` / display id selects; `0` is the
    /// primary display.
    pub index: usize,
    /// Native width in pixels, as the display reports it.
    pub width: u32,
    /// Native height in pixels, as the display reports it.
    pub height: u32,
}

/// What a capture backend must produce for one session.
///
/// The engine fills this in before the first frame. The three atomics are the
/// engine-to-capture control channel and stay valid for the whole session:
///
/// - [`CaptureConfig::force_keyframe`] is set by the engine's frame sink when
///   the sender dropped a frame, and by [`CaptureHandle::request_keyframe`];
/// - [`CaptureConfig::stop`] asks the capture thread to exit;
/// - [`CaptureConfig::epoch_us`] is the session's media epoch, shared with the
///   audio backend so both PTS streams land on one client playout clock.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// Which display to capture; the same index [`DisplaySource::display`] was
    /// asked for.
    pub display_index: usize,
    /// Native display width in pixels.
    pub display_width: u32,
    /// Native display height in pixels.
    pub display_height: u32,
    /// Initial encoded width (even, already clamped to the display).
    pub width: u32,
    /// Initial encoded height (even, already clamped to the display).
    pub height: u32,
    /// Initial frame rate.
    pub fps: u32,
    /// Initial encoder bitrate in bits per second.
    pub bitrate_bps: u32,
    /// Wire codec id the client negotiated (`oyna_transport::codec`).
    pub codec: u8,
    /// Use the quality-oriented encoder preset (P6 + VBR on Windows).
    pub encode_quality: bool,
    /// Shared session media epoch; the capture thread sets it when zero.
    pub epoch_us: Arc<AtomicU64>,
    /// Set to stop the capture thread.
    pub stop: Arc<AtomicBool>,
    /// Set to request an IDR on the next frame.
    pub force_keyframe: Arc<AtomicBool>,
    /// Frames the capture emitted whose content actually changed. The session's
    /// still detector runs on its own timer (a still screen sends no packets to
    /// tick the session loop) and reads this to know that new content re-armed
    /// a still period (plan 07 M2).
    pub motion_frames: Arc<AtomicU64>,
}

impl CaptureConfig {
    /// The current encoder target, derived from the initial fields.
    #[must_use]
    pub fn target(&self) -> CaptureTarget {
        CaptureTarget {
            width: self.width,
            height: self.height,
            bitrate_bps: self.bitrate_bps,
        }
    }
}

/// A new encoder target latched by ABR or by a control message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureTarget {
    /// Encoded width in pixels; always even.
    pub width: u32,
    /// Encoded height in pixels; always even.
    pub height: u32,
    /// Encoder bitrate in bits per second.
    pub bitrate_bps: u32,
}

/// One encoded access unit, borrowed from the encoder's buffer.
///
/// The backend calls [`FrameSink::on_encoded`] from its encoder callback and
/// keeps ownership of `data`; the engine copies it into the transport's
/// datagrams before returning.
#[derive(Debug, Clone, Copy)]
pub struct EncodedFrame<'a> {
    /// Annex-B (H.264/HEVC) or OBU (AV1) bytes for one access unit.
    pub data: &'a [u8],
    /// Whether this access unit is a keyframe (an IDR, or an AV1 keyframe).
    pub keyframe: bool,
    /// Presentation time in microseconds on the session epoch.
    pub pts_us: u64,
    /// Host monotonic timestamp taken when the frame was captured.
    pub capture_host_us: u64,
    /// Host monotonic timestamp taken when the frame was handed to the engine.
    pub send_host_us: u64,
}

/// Receives encoded frames from a capture backend.
pub trait FrameSink: Send + Sync {
    /// Delivers one encoded access unit. Called from the encoder's thread.
    fn on_encoded(&self, frame: EncodedFrame<'_>);
}

/// A running capture and encode session.
pub trait CaptureHandle: Send {
    /// Latches a new encoder target. The capture thread restarts the encoder
    /// on its next frame, which is what makes the decoder resynchronise; this
    /// must not itself request an IDR (the restart already sends one).
    fn reconfigure(&mut self, target: CaptureTarget);

    /// Latches a new bitrate and requests a keyframe: the decoder must resync
    /// at the new rate.
    fn set_bitrate_bps(&mut self, bitrate_bps: u32);

    /// Latches a new frame rate.
    fn set_fps(&mut self, fps: u32);

    /// Requests an IDR on the next frame without changing the target.
    fn request_keyframe(&mut self);

    /// Frames whose content actually changed, when the backend can tell.
    ///
    /// The still-screen refinement pass uses this: frames the capture emits
    /// for an unchanged picture (a keyframe request, an encoder reconfigure)
    /// must not arm another refinement. Backends that cannot compare frames
    /// keep the default and refine on the quiet timer alone.
    fn motion_frames(&self) -> u64 {
        0
    }

    /// Stops capture and waits for the encoder to release the surface.
    fn stop(&mut self);
}

/// Displays and hardware encoders on this machine.
pub trait DisplaySource: Send + Sync {
    /// Optionally start a bounded metadata lookup for an admitted viewer
    /// while its greeting is in flight. Must not start capture, prompt for
    /// permission, or change a display. The next request can still be audio.
    fn prepare_display(&self, _index: usize) {}

    /// Codecs this machine can hardware-encode. The result is cached by the
    /// backend: the engine calls it once per session and once for mDNS.
    fn codecs(&self) -> CodecSet;

    /// Name shown in a viewer's display picker. Backends override this; the
    /// default keeps the Windows wording the viewers have always been sent.
    fn display_name(&self) -> &'static str {
        "Windows desktop"
    }

    /// Native size of one display. `0` is the primary display.
    ///
    /// # Errors
    ///
    /// A message naming the display when it is missing or cannot be queried.
    fn display(&self, index: usize) -> Result<DisplayInfo, String>;

    /// Every display this backend can capture, in index order.
    ///
    /// Plan 16 uses this to validate `streamOpen`'s display id and to notice a
    /// display that was unplugged. The default is the single display
    /// [`DisplaySource::display`] reports, which is the truth for a backend
    /// that only ever captures one.
    ///
    /// # Errors
    ///
    /// A message when the displays cannot be enumerated (no permission, no
    /// display attached).
    fn displays(&self) -> Result<Vec<DisplayInfo>, String> {
        Ok(vec![self.display(0)?])
    }

    /// Switches the display's refresh rate to scan out at least `fps` at the
    /// streamed pixel size, and returns the rate it will actually scan out at.
    ///
    /// The engine calls this once per session, before capture starts, only
    /// when the viewer asked for it (hello flag bit 0). `None` means the
    /// backend cannot change the refresh rate, so the stream keeps the
    /// requested fps. The default is `None`.
    fn match_refresh(&self, _index: usize, _width: u32, _height: u32, _fps: u32) -> Option<u32> {
        None
    }

    /// The refresh rate of one display, in hertz.
    ///
    /// This is what the host advertises as `maxFps` (Phase 3 plan 08 M1): the
    /// highest frame rate it can produce is the rate its output scans out at.
    /// The default is `None`, which a viewer reads as "no ceiling known" — the
    /// safe answer for a backend that cannot say, because a wrong ceiling would
    /// cap a session that could have run faster.
    fn output_refresh_hz(&self, _index: usize) -> Option<u16> {
        None
    }

    /// Whether this backend can run one capture pipeline per display.
    ///
    /// Only this flag makes the host advertise `multiDisplay` (plan 16 MD2).
    /// The Windows host keeps the default `false` until it has a second
    /// pipeline, so a Windows viewer is never told it can open a display the
    /// host cannot serve.
    fn supports_multi_display(&self) -> bool {
        false
    }

    /// Starts capture and encoding for one session.
    ///
    /// # Errors
    ///
    /// A message describing why capture could not start; the engine serves the
    /// session without video rather than dropping the viewer.
    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String>;
}

/// Pointer and keyboard injection.
///
/// The engine owns admission, so it only calls these once the viewer is
/// allowed to control the host. Button masks use the VNC convention
/// (1 left, 2 middle, 4 right) that [`crate::rfb_buttons`] produces.
pub trait InputSink: Send {
    /// Absolute pointer position in display pixels.
    fn pointer(&mut self, buttons: u8, x: u16, y: u16);

    /// Relative motion for pointer-locked sessions, with the button mask and
    /// wheel delta that arrived in the same packet.
    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, scroll_x: i16, scroll_y: i16);

    /// Wheel delta at the current pointer position.
    fn scroll(&mut self, scroll_x: i16, scroll_y: i16);

    /// X11 keysym press or release.
    fn key(&mut self, down: bool, keysym: u32);

    /// Multi-touch contact injection (Phase 2 D5).
    /// Default implementation maps active contact to absolute pointer.
    fn touch(&mut self, event: &oyna_protocol::TouchEvent) {
        let buttons = u8::from(event.action == 0 || event.action == 1);
        self.pointer(buttons, event.x, event.y);
    }

    /// Pen digitizer injection (Phase 2 D5).
    /// Default implementation maps active tip/hover to pointer.
    fn pen(&mut self, event: &oyna_protocol::PenEvent) {
        let buttons = u8::from(event.action == 0 || event.action == 1);
        self.pointer(buttons, event.x, event.y);
    }

    /// Releases every key and button this session still holds.
    fn release_all(&mut self);
}

/// Creates one injector per session, bound to the captured display's size.
pub trait InputSource: Send + Sync {
    /// `width` and `height` are the native display size the engine is
    /// streaming, so absolute coordinates can be mapped to the desktop.
    fn open(&self, width: u32, height: u32) -> Box<dyn InputSink>;
}

/// Virtual gamepad injection (Phase 3 plan 03 / 04).
///
/// One sink serves the whole host, not one session: player slots are a host
/// resource, so two viewers on one PC get slots 0 and 1 rather than both
/// getting 0. [`crate::PadSlots`] owns the slot map and calls this; the sink
/// only knows how to make a slot behave like a pad.
///
/// Every method is called from the session that owns the pad, under the slot
/// map's lock, so an implementation must not block.
pub trait GamepadSink: Send {
    /// Makes `slot` a pad of `kind` with a human-readable `name`.
    ///
    /// Returns `false` when the platform cannot provide the pad (no driver, no
    /// free device); the host then answers the viewer with a refusal instead of
    /// pretending the pad exists.
    fn attach(&mut self, slot: u8, kind: oyna_protocol::PadKind, name: &str) -> bool;

    /// Applies one complete snapshot to `slot`.
    ///
    /// Snapshots are idempotent, so a repeated or reordered one is harmless.
    /// A slot that was never attached is ignored.
    fn update(&mut self, slot: u8, state: &oyna_protocol::GamepadState);

    /// Unplugs `slot`. Called on detach, on session end and on keep-alive
    /// timeout, so a viewer that vanishes never leaves a button held.
    fn detach(&mut self, slot: u8);
}

/// Where a [`GamepadSink`] reports rumble the game asked for.
///
/// The arguments are `(slot, low, high)`; the host maps the slot back to the
/// viewer that owns it and sends the command there.
pub type RumbleCallback = Arc<dyn Fn(u8, u16, u16) + Send + Sync>;

/// Creates the host's one [`GamepadSink`].
pub trait GamepadSource: Send + Sync {
    /// Whether this platform can inject virtual pads at all.
    ///
    /// The engine advertises the `gamepad` capability only when this is true,
    /// so a viewer never attaches a pad that nothing would inject.
    fn available(&self) -> bool {
        true
    }

    /// Opens the sink. `rumble` is called whenever the game changes a motor.
    fn open(&self, rumble: RumbleCallback) -> Box<dyn GamepadSink>;

    /// Whether a pad here types and clicks instead of being a real pad (the
    /// Mac, see [`crate::pad_keys`]). Then a session needs keyboard and
    /// pointer permission to use one, so "controller only" never becomes
    /// keyboard control.
    fn acts_as_keyboard(&self) -> bool {
        false
    }

    /// What the platform's controller driver looks like right now.
    ///
    /// The default is [`ControllerDriver::Missing`], which is right for a
    /// platform with no driver to install; a platform that has one overrides
    /// this with a fresh probe.
    fn driver(&self) -> ControllerDriver {
        ControllerDriver::Missing
    }
}

/// What the host's controller driver looks like right now (plan 04 M4).
///
/// The shell shows this so a person can tell "controllers do not work here"
/// from "controllers need a small driver". It is asked fresh each time rather
/// than cached at start-up: the driver can be installed mid-session, and the
/// next cast must see it without an app restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerDriver {
    /// The driver is not installed. A viewer's pad is refused, and the shell
    /// offers to install it.
    Missing,
    /// The driver is installed and usable. `version` is what the driver
    /// reports, or empty when it could not be read — a driver that opens is
    /// usable whether or not its version string is legible.
    Ready {
        /// The driver's own version, for the shell's status line.
        version: String,
    },
    /// The probe itself failed, which is not the same as "not installed": the
    /// shell says so rather than offering an install that would not help.
    Failed {
        /// What went wrong, for the log and the status line.
        reason: String,
    },
}

impl ControllerDriver {
    /// Whether a pad can be injected right now.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// The wire value the shell reads: 0 missing, 1 ready, 2 failed.
    #[must_use]
    pub const fn wire_id(&self) -> i32 {
        match self {
            Self::Missing => 0,
            Self::Ready { .. } => 1,
            Self::Failed { .. } => 2,
        }
    }

    /// The version when ready, the reason when failed, and empty when missing.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::Missing => "",
            Self::Ready { version } => version,
            Self::Failed { reason } => reason,
        }
    }
}

/// What a platform's driver probe found, before it is interpreted.
///
/// The split exists so the decision is testable without a driver: a platform
/// fills this from whatever its API gives it, and [`DriverProbe::classify`]
/// turns it into the status the shell shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriverProbe {
    /// Whether the driver's device interface is present and openable.
    pub device_present: bool,
    /// The driver's file version, when it could be read.
    pub version: Option<String>,
    /// Why the probe failed, when it did. A probe that failed says nothing
    /// about whether the driver is installed.
    pub error: Option<String>,
}

impl DriverProbe {
    /// Interprets the probe.
    ///
    /// A probe error wins over everything: "we could not look" must not be
    /// reported as "it is not there", because the shell would then offer an
    /// install that cannot help.
    #[must_use]
    pub fn classify(&self) -> ControllerDriver {
        if let Some(reason) = &self.error {
            return ControllerDriver::Failed {
                reason: reason.clone(),
            };
        }
        if !self.device_present {
            return ControllerDriver::Missing;
        }
        ControllerDriver::Ready {
            version: self.version.clone().unwrap_or_default(),
        }
    }
}

/// The sink for a platform with no virtual gamepad (the Mac host, G1).
///
/// It refuses every attach, so the host never advertises the capability and a
/// viewer never sends a pad message.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoGamepads;

impl GamepadSource for NoGamepads {
    fn available(&self) -> bool {
        false
    }

    fn open(&self, _rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        Box::new(NoGamepadSink)
    }
}

/// The [`GamepadSink`] [`NoGamepads`] hands out.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoGamepadSink;

impl GamepadSink for NoGamepadSink {
    fn attach(&mut self, _slot: u8, _kind: oyna_protocol::PadKind, _name: &str) -> bool {
        false
    }

    fn update(&mut self, _slot: u8, _state: &oyna_protocol::GamepadState) {}

    fn detach(&mut self, _slot: u8) {}
}

/// The host's clipboard: text, and pictures where the platform has them.
pub trait Clipboard: Send + Sync {
    /// Current clipboard text, or `None` when it holds no text.
    fn read_text(&self) -> Option<String>;

    /// Replaces the clipboard text; `false` when the OS refused.
    fn write_text(&self, text: &str) -> bool;

    /// A number the system bumps on every clipboard change, when it keeps one
    /// (`NSPasteboard.changeCount`, `GetClipboardSequenceNumber`).
    ///
    /// Automatic sync polls this a few times a second and reads the text only
    /// when it moved. `None`, the default, makes the watcher compare the text
    /// itself, about once a second.
    fn change_count(&self) -> Option<u64> {
        None
    }

    /// Whether this clipboard handles pictures. A host that says yes offers
    /// `clipboardPictures`; it must also have a [`Clipboard::change_count`],
    /// because comparing pictures once a second would be wasteful.
    fn carries_pictures(&self) -> bool {
        false
    }

    /// The picture on the clipboard as a PNG or JPEG file no larger than
    /// [`oyna_protocol::CLIPBOARD_PICTURE_LIMIT`], or `None` when there is none
    /// (or it cannot be made to fit).
    ///
    /// May take a while; the engine calls it away from the session's loop.
    fn read_picture(&self) -> Option<Vec<u8>> {
        None
    }

    /// Replaces the clipboard with a picture, given as a PNG or JPEG file that
    /// already passed [`oyna_protocol::clipboard_picture_info`]; `false` when
    /// it could not be decoded or the OS refused. Called like `read_picture`.
    fn write_picture(&self, _picture: &[u8]) -> bool {
        false
    }
}

/// Opens the destination one receiving file session writes into.
///
/// The engine asks once per session, before it sends the capabilities, so a
/// destination that cannot be opened is advertised as "this host takes no
/// files" instead of failing halfway through a transfer. The sink returned here
/// owns the partial file and must delete it on drop.
pub trait FileSinkSource: Send + Sync {
    /// A fresh sink for one session (one transfer at a time).
    ///
    /// # Errors
    ///
    /// A message when the destination cannot be created or opened.
    fn open(&self) -> Result<Box<dyn oyna_protocol::FileSink>, String>;
}

/// Where encoded audio leaves a session.
///
/// Opus goes over the session's OYN2 sender when there is one and falls back
/// to the reliable OYN1 writer; PCM always uses the writer.
pub struct AudioOutput {
    /// Reliable connection: PCM, and Opus when UDP is not active.
    pub packet_tx: mpsc::Sender<Vec<u8>>,
    /// The session's OYN2 sender; Opus uses it (sealed when paired).
    pub sender: Option<Arc<oyna_transport::ThreadedSender>>,
}

impl fmt::Debug for AudioOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AudioOutput")
            .field("udp", &self.sender.is_some())
            .finish_non_exhaustive()
    }
}

/// Opus bitrate a session falls back to when `--audio-bitrate` cannot be
/// represented: 128 kbps (hosts used 192 before; 128 leaves room for
/// redundancy and is still transparent for system audio).
pub const DEFAULT_AUDIO_BITRATE_BPS: i32 = crate::opus::DEFAULT_BITRATE_BPS;

/// How one session should capture audio.
///
/// `mode` holds an [`oyna_protocol::AudioMode`] as `u8` and is updated by
/// control 21; `stop` and `epoch_us` are the same atomics the engine watches.
pub struct AudioConfig {
    /// Where encoded audio goes.
    pub output: AudioOutput,
    /// Negotiated audio mode, as [`oyna_protocol::AudioMode`] `as u8`.
    pub mode: Arc<std::sync::atomic::AtomicU8>,
    /// Whether the session is in game mode, which halves the audio frame to
    /// 10 ms (Phase 3 plan 12 M1).
    pub game: Arc<AtomicBool>,
    /// Set to stop the audio thread.
    pub stop: Arc<AtomicBool>,
    /// Shared session epoch.
    pub epoch_us: Arc<AtomicU64>,
    /// Target Opus bitrate in bits per second.
    pub bitrate_bps: i32,
    /// Previous audio frames copied into each datagram (0-3).
    pub redundancy: u8,
}

impl fmt::Debug for AudioConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AudioConfig")
            .field("bitrate_bps", &self.bitrate_bps)
            .field("redundancy", &self.redundancy)
            .finish_non_exhaustive()
    }
}

/// A running audio capture.
pub trait AudioHandle: Send {
    /// Stops capture and joins the audio thread.
    fn stop(self: Box<Self>);
}

/// System audio capture.
pub trait AudioSource: Send + Sync {
    /// Whether this build can encode Opus; decides the `audioCodecs` list.
    fn opus_available(&self) -> bool;

    /// Starts loopback capture for one session.
    ///
    /// # Errors
    ///
    /// A message describing why audio is unavailable; the session continues
    /// without audio and advertises PCM/Opus off.
    fn start(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String>;

    /// Capture without waiting for video to establish a presentation clock.
    ///
    /// # Errors
    /// Fails when capture cannot start.
    fn start_listener(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String> {
        self.start(config)
    }
}

/// A guard holding an active mute on the default output device.
///
/// Drops automatically when the session terminates or audio stops.
pub trait MuteGuard: Send {
    /// Explicitly restore the saved audio state (or it will restore on drop).
    fn restore(&mut self);
}

/// Controls host speaker / audio output muting during active casting or streaming (Plan 18 SC4 / Phase 2 D5).
pub trait AudioMuteControl: Send + Sync {
    /// Records current mute/volume state and mutes the default output device.
    /// Returns a guard that restores the previous state when dropped or restored.
    ///
    /// # Errors
    ///
    /// A message describing why the output device could not be muted.
    fn mute(&self) -> Result<Box<dyn MuteGuard>, String>;

    /// Restores any un-restored state left over from a previous host crash or sudden kill.
    ///
    /// # Errors
    ///
    /// A message when leftover state cannot be read or restored.
    fn restore_leftover(&self) -> Result<(), String> {
        Ok(())
    }
}

/// A mute controller that does nothing, for tests or platforms without output control.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopAudioMute;

struct NoopMuteGuard;

impl MuteGuard for NoopMuteGuard {
    fn restore(&mut self) {}
}

impl AudioMuteControl for NoopAudioMute {
    fn mute(&self) -> Result<Box<dyn MuteGuard>, String> {
        Ok(Box::new(NoopMuteGuard))
    }
}

/// What to advertise over mDNS.
#[derive(Debug, Clone, Copy)]
pub struct AdvertiseInfo<'a> {
    /// Human-readable instance name.
    pub instance_name: &'a str,
    /// Bound control port.
    pub port: u16,
    /// Stable host uuid, `{platform}-{lowercased instance name}`.
    pub host_uuid: &'a str,
    /// Platform tag in the TXT record (`windows`, `macos`).
    pub platform: &'a str,
    /// Advertised default frame rate.
    pub fps: u32,
    /// Whether the host requires pairing or a trusted device.
    pub paired: bool,
    /// Today's resolvable id from the advertising key (plan 14 A).
    ///
    /// `None` still advertises a neutral label, but the owner's devices cannot
    /// resolve this host by name; they connect by address after a scan shows
    /// the platform word alone.
    pub rid: Option<[u8; oyna_core::RID_LEN]>,
}

/// Protocol version range advertised in TXT `ver`.
const TXT_VERSION: &str = "1";

impl AdvertiseInfo<'_> {
    /// The TXT record for DNS-SD: length-prefixed `key=value` entries, in a
    /// stable order, with nothing about the hardware or the pairing in it.
    #[must_use]
    pub fn txt_record(&self) -> Vec<u8> {
        let mut entries: Vec<String> = Vec::with_capacity(5);
        let name = self.instance_name.trim();
        if !name.is_empty() {
            entries.push(format!("name={name}"));
        }
        if let Some(rid) = &self.rid {
            entries.push(format!("rid={}", oyna_core::rid_hex(rid)));
        }
        entries.push("role=host".to_string());
        entries.push("state=ready".to_string());
        entries.push(format!("ver={TXT_VERSION}"));

        let mut out = Vec::new();
        for entry in entries {
            let bytes = entry.as_bytes();
            debug_assert!(bytes.len() < 256, "a TXT entry is at most 255 bytes");
            out.push(u8::try_from(bytes.len()).unwrap_or(255));
            out.extend_from_slice(bytes);
        }
        out
    }
}

/// Publishes the host on the local network.
pub trait Advertiser: Send + Sync {
    /// Registers `_oyna._tcp` until [`Advertiser::unregister`].
    ///
    /// # Errors
    ///
    /// A message when mDNS is unavailable; the engine keeps accepting by IP.
    fn register(&self, info: &AdvertiseInfo<'_>) -> Result<(), String>;

    /// Withdraws the registration.
    fn unregister(&self);
}

/// The host's monotonic clock in microseconds.
///
/// This must be the same clock the capture backend stamps frames with, and it
/// must be system-wide (on Windows it is QPC, shared with the WGC worker
/// process), because timestamps cross process and network boundaries.
pub trait HostClock: Send + Sync {
    /// Monotonic microseconds since boot.
    fn now_us(&self) -> u64;
}

/// The interfaces a trusted viewer can wake this machine on (plan 17, WK2).
///
/// A host reports only interfaces that are up, have a hardware address and an
/// IPv4 address, so the viewer gets a broadcast address that can actually
/// carry a magic packet. `None` from [`Backends::wake`] means this platform
/// has no wake information and the `wake` capability is never sent.
pub trait WakeSource: Send + Sync + fmt::Debug {
    /// One entry per reachable IPv4 interface, in a stable order.
    fn interfaces(&self) -> Vec<oyna_protocol::WakeInterface>;
}

/// The platform grants the host needs before it can serve a viewer.
///
/// Implementations only read the current state: a preflight probe never
/// prompts, so the engine can ask at startup and a shell can ask again while a
/// person fixes the setting.
pub trait PermissionSource: Send + Sync {
    /// One human-readable message per missing permission; empty when all are
    /// granted.
    fn missing(&self) -> Vec<String>;
}

/// The screen a viewer is watching, as the host understands it.
///
/// The viewer's hello carries the size and rate it asked to stream at, which is
/// the shape the host has to produce. A host that can make a display of that
/// shape — the Windows virtual display — makes one and captures it, so the
/// game is on the display being captured without anything having to be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerScreen {
    /// The width the viewer asked for, in pixels.
    pub width: u32,
    /// The height the viewer asked for, in pixels.
    pub height: u32,
    /// The rate the viewer asked for, in millihertz.
    pub refresh_millihz: u32,
}

impl ViewerScreen {
    /// The screen a hello asks for.
    ///
    /// A hello with no size or no rate names no screen: the viewer did not say
    /// what it is watching, so there is nothing to match.
    #[must_use]
    pub fn from_hello(hello: &oyna_protocol::Hello) -> Option<Self> {
        if hello.width == 0 || hello.height == 0 || hello.fps == 0 {
            return None;
        }
        Some(Self {
            width: u32::from(hello.width),
            height: u32::from(hello.height),
            refresh_millihz: u32::from(hello.fps) * 1_000,
        })
    }
}

/// A display a session is running on, held for as long as the session runs.
///
/// Dropping it puts the machine back the way it was found: the physical screen
/// comes back and the display the session added goes away.
pub trait DisplayLease: Send {
    /// The monitor index the capture pipeline should read.
    fn monitor(&self) -> usize;
}

/// Makes a display shaped like the viewer's, when the platform can.
///
/// The engine asks once per session, before capture starts, and keeps the lease
/// until the session ends. A selector that cannot make one returns an error and
/// the session uses the display it was configured with — a host that cannot
/// match must still serve.
pub trait DisplaySelector: Send + Sync {
    /// Prepares a display for this viewer and returns the lease that holds it.
    ///
    /// # Errors
    ///
    /// A human-readable reason the display could not be made. The session logs
    /// it and carries on with the configured monitor.
    fn select(&self, viewer: ViewerScreen) -> Result<Box<dyn DisplayLease>, String>;
}

/// What this PC's own cursor is doing.
///
/// A first-person game hides the cursor and confines it to a region smaller
/// than the display when it takes the mouse for aiming. Both together are the
/// signal the viewer needs to lock the pointer without the person having to
/// find a toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorState {
    /// Whether the cursor is drawn at all.
    pub visible: bool,
    /// Whether it is confined to a region smaller than the display.
    pub clipped: bool,
}

impl CursorState {
    /// Whether the game has taken the mouse: hidden and confined.
    #[must_use]
    pub fn captured(&self) -> bool {
        oyna_protocol::cursor_captured(self.visible, self.clipped)
    }
}

/// Reads this PC's own cursor, for the viewer's auto-relative rule.
///
/// `None` on a platform that cannot tell, which is also what a host without the
/// `cursor` capability uses: the source is then never consulted.
pub trait CursorSource: Send + Sync {
    /// The cursor as it is now, or `None` when it cannot be read.
    fn cursor(&self) -> Option<CursorState>;
}

/// Everything the engine needs from the platform.
///
/// One value per host process; the engine never replaces a backend after
/// startup.
pub struct Backends {
    /// Displays and hardware encoders.
    pub display: Arc<dyn DisplaySource>,
    /// Pointer and keyboard injection.
    pub input: Arc<dyn InputSource>,
    /// Virtual gamepad injection and the host's player slots (Phase 3 plan 03).
    ///
    /// One map for the whole host, not one per session: player slots are a host
    /// resource, so two viewers get slots 0 and 1. [`NoGamepads`] behind it on a
    /// platform that cannot provide a pad.
    pub gamepads: crate::gamepad::SharedPads,
    /// System audio, when the platform has it.
    pub audio: Option<Arc<dyn AudioSource>>,
    /// Host speaker / audio output muting during casting/streaming.
    pub audio_mute: Option<Arc<dyn AudioMuteControl>>,
    /// Host clipboard.
    pub clipboard: Arc<dyn Clipboard>,
    /// Incoming file transfers, when the platform can receive them.
    pub files: Option<Arc<dyn FileSinkSource>>,
    /// mDNS registration, when the platform has a responder.
    pub advertiser: Option<Arc<dyn Advertiser>>,
    /// Monotonic clock shared with capture.
    pub clock: Arc<dyn HostClock>,
    /// Consent and one-off prompts.
    pub prompter: Arc<dyn HostPrompter>,
    /// Session lifecycle events for a menu-bar or window shell.
    pub observer: Arc<dyn HostObserver>,
    /// Idle-sleep assertions held while sessions are served.
    pub power: Option<Arc<SessionPower>>,
    /// Wake-on-LAN details for trusted viewers.
    pub wake: Option<Arc<dyn WakeSource>>,
    /// Preflight probes for the platform's privacy grants, when it has any.
    pub permissions: Option<Arc<dyn PermissionSource>>,
    /// Whether a full-screen game is in front (Phase 3 plan 02 M5).
    ///
    /// `None` on a platform that cannot tell, which is also what a host without
    /// the `game` capability uses: the source is then never consulted.
    pub fullscreen: Option<Arc<dyn crate::game_detect::FullscreenSource>>,
    /// Makes a display shaped like the viewer's, when the platform can.
    ///
    /// `None` on a platform that cannot, and on a host where the person turned
    /// matching off: the session then captures the configured monitor.
    pub display_selector: Option<Arc<dyn DisplaySelector>>,
    /// This PC's own cursor, for the viewer's auto-relative rule (plan 07 M6).
    ///
    /// `None` on a platform that cannot tell, and on a host that does not
    /// advertise the `cursor` capability.
    pub cursor: Option<Arc<dyn CursorSource>>,
    /// Receives files sent outside a session (task 29). `None` closes every
    /// Drop connection without answering it, as an older Oyna does.
    pub drops: Option<Arc<oyna_drop::DropService>>,
    /// The live-session handle the host app keeps, to send files to the
    /// connected device. `None` makes the engine keep its own, which nothing
    /// outside it can reach.
    pub coordinator: Option<Arc<crate::takeover::SessionCoordinator>>,
}

impl fmt::Debug for Backends {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Backends")
            .field("audio", &self.audio.is_some())
            .field("audio_mute", &self.audio_mute.is_some())
            .field("files", &self.files.is_some())
            .field(
                "gamepads",
                &self.gamepads.lock().is_ok_and(|pads| pads.available()),
            )
            .field("advertiser", &self.advertiser.is_some())
            .field("power", &self.power.is_some())
            .field("wake", &self.wake.is_some())
            .field("permissions", &self.permissions.is_some())
            .field("fullscreen", &self.fullscreen.is_some())
            .field("display_selector", &self.display_selector.is_some())
            .field("cursor", &self.cursor.is_some())
            .field("drops", &self.drops.is_some())
            .field("coordinator", &self.coordinator.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{AdvertiseInfo, ControllerDriver, DriverProbe};

    fn advertised(name: &str, rid: Option<[u8; oyna_core::RID_LEN]>) -> AdvertiseInfo<'_> {
        AdvertiseInfo {
            instance_name: name,
            port: 5901,
            host_uuid: "macos-mac mini",
            platform: "macos",
            fps: 60,
            paired: true,
            rid,
        }
    }

    #[test]
    fn txt_record_is_neutral_and_stable() {
        let record = advertised("Mac Mini", Some([0xAB; oyna_core::RID_LEN])).txt_record();
        let mut rest = record.as_slice();
        let mut entries = Vec::new();
        while let Some((&len, tail)) = rest.split_first() {
            let (entry, tail) = tail.split_at(usize::from(len));
            entries.push(std::str::from_utf8(entry).expect("TXT entries are UTF-8"));
            rest = tail;
        }
        assert_eq!(
            entries,
            [
                "name=Mac Mini",
                "rid=abababababababab",
                "role=host",
                "state=ready",
                "ver=1",
            ]
        );
        // Nothing about hardware or pairing state is in the record.
        let text = String::from_utf8_lossy(&record);
        for forbidden in ["uuid", "codec", "fps", "paired", "abugeek"] {
            assert!(
                !text.contains(forbidden),
                "{forbidden} must not be advertised"
            );
        }
    }

    #[test]
    fn no_identity_still_advertises_the_role() {
        let record = advertised("", None).txt_record();
        let text = String::from_utf8_lossy(&record);
        assert!(!text.contains("rid="), "no rid without an identity");
        assert!(text.contains("role=host"));
    }

    #[test]
    fn a_present_driver_with_a_version_is_ready() {
        let probe = DriverProbe {
            device_present: true,
            version: Some(String::from("1.22.0")),
            error: None,
        };
        let driver = probe.classify();
        assert_eq!(
            driver,
            ControllerDriver::Ready {
                version: String::from("1.22.0")
            }
        );
        assert!(driver.is_ready());
        assert_eq!(driver.wire_id(), 1);
        assert_eq!(driver.detail(), "1.22.0");
    }

    #[test]
    fn a_present_driver_without_a_version_is_still_ready() {
        // The version is for the status line. A driver that opens is usable
        // whether or not its file version is legible, so an unreadable version
        // must not turn a working driver into a broken one.
        let probe = DriverProbe {
            device_present: true,
            version: None,
            error: None,
        };
        let driver = probe.classify();
        assert!(driver.is_ready());
        assert_eq!(driver.detail(), "");
    }

    #[test]
    fn an_absent_driver_is_missing() {
        let driver = DriverProbe::default().classify();
        assert_eq!(driver, ControllerDriver::Missing);
        assert!(!driver.is_ready());
        assert_eq!(driver.wire_id(), 0);
        assert_eq!(driver.detail(), "");
    }

    #[test]
    fn a_failed_probe_is_not_reported_as_missing() {
        // "We could not look" and "it is not there" lead to different things:
        // the second offers an install, and offering one for a probe failure
        // would send a person through a UAC prompt that cannot help.
        let probe = DriverProbe {
            device_present: false,
            version: None,
            error: Some(String::from("the device list could not be read")),
        };
        let driver = probe.classify();
        assert_eq!(
            driver,
            ControllerDriver::Failed {
                reason: String::from("the device list could not be read")
            }
        );
        assert!(!driver.is_ready());
        assert_eq!(driver.wire_id(), 2);
        assert_eq!(driver.detail(), "the device list could not be read");
    }

    #[test]
    fn a_probe_error_wins_over_a_present_device() {
        // A device that is there but could not be opened is a failure, not a
        // working driver: the pad would be refused either way, and the shell
        // should say why.
        let probe = DriverProbe {
            device_present: true,
            version: Some(String::from("1.22.0")),
            error: Some(String::from("access denied")),
        };
        assert_eq!(
            probe.classify(),
            ControllerDriver::Failed {
                reason: String::from("access denied")
            }
        );
    }

    #[test]
    fn a_platform_with_no_driver_reports_missing() {
        // The Mac host has no driver to install, so the default is the honest
        // answer and the shell shows no install prompt.
        use super::{GamepadSource, NoGamepads};
        assert_eq!(NoGamepads.driver(), ControllerDriver::Missing);
    }
}
