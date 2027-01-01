//! The capabilities document the host sends after the ack.
//!
//! The bytes are produced by [`oyna_protocol::capabilities_packet`]; this
//! module only decides which values go in. The golden test in `tests.rs` pins
//! the exact JSON so a refactor cannot quietly change a key, an order or a
//! value the viewers parse.

use oyna_protocol::{
    CapabilityExtras, FilesCapability, GameCapability, GamepadCapability, MultiDisplayCapability,
    UdpInputCapability, WakeInterface, capabilities_packet_with_extras,
};

/// Display name the Windows host advertises; the JSON key viewers read.
pub const WINDOWS_DISPLAY_NAME: &str = "Windows desktop";

/// What this host can do, as sent in the capabilities packet.
#[allow(clippy::struct_excessive_bools)] // one flag per wire capability
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent optional capability, not a state machine"
)]
pub struct Capabilities {
    /// Native display width in pixels.
    pub width: u16,
    /// Native display height in pixels.
    pub height: u16,
    /// Whether system audio capture started for this session.
    pub audio: bool,
    /// Whether Opus is offered alongside PCM.
    pub opus: bool,
    /// The name the viewer's display picker shows. Passed in rather than
    /// assumed, because it used to be hardcoded to the Windows wording and a
    /// Mac viewer showed "Windows desktop".
    pub display_name: &'static str,
    /// The `files` object, when this viewer may send files. `None` means the
    /// viewer must not send a single file packet.
    pub files: Option<FilesCapability>,
    /// The `multiDisplay` object, when this host can serve one capture
    /// pipeline per display (plan 16).
    pub multi_display: Option<MultiDisplayCapability>,
    /// The `wake` object, only for a viewer this Mac trusts as a device. `None`
    /// means the viewer never learns this machine's hardware addresses.
    pub wake: Option<Vec<WakeInterface>>,
    /// The `udpInput` object (plan 10). `None` keeps every input event on the
    /// reliable path.
    pub udp_input: Option<UdpInputCapability>,
    /// The `gamepad` object (Phase 3 plan 03). `None` means this host injects
    /// no virtual pads, so a viewer must not attach one.
    pub gamepad: Option<GamepadCapability>,
    /// The `game` object (Phase 3 plan 02). `None` means this host offers no
    /// game mode, so a viewer hides the Desk/Game switch.
    pub game: Option<GameCapability>,
    /// The `maxFps` number (Phase 3 plan 08). The highest frame rate this host
    /// can produce: the lower of its capture output's refresh and what the
    /// encoder keeps up with. `None` means "no limit known", which is what an
    /// older host says and what a viewer must read as no ceiling.
    pub max_fps: Option<u16>,
    /// Plan 14 PR2: this session will receive the host's advertising key.
    /// Only a mutually authenticated device session sets it.
    pub adv_key: bool,
    /// The `cursor` object (Phase 3 plan 07 M6). Set only when the platform can
    /// read its own cursor, so a viewer never waits for a `cursorUpdate` that
    /// will not come.
    pub cursor: Option<oyna_protocol::CursorCapability>,
    /// The `viewOnly` flag: this viewer may watch but not control, so it can
    /// say so instead of offering controls the host ignores.
    pub view_only: bool,
    /// This viewer may use the clipboard.
    pub clipboard: bool,
    /// The `clipboardSync` object: this paired device may turn on automatic
    /// clipboard sync.
    pub clipboard_sync: bool,
    /// The `clipboardPictures` object: the clipboard carries pictures as well
    /// as text.
    pub clipboard_pictures: bool,
    /// The `sendFiles` object: this host can send files to this paired device
    /// once it says it can receive them.
    pub send_files: bool,
}

impl Capabilities {
    /// Builds the capabilities for one session, without file receiving.
    #[must_use]
    pub const fn new(
        width: u16,
        height: u16,
        audio: bool,
        opus: bool,
        display_name: &'static str,
    ) -> Self {
        Self {
            width,
            height,
            audio,
            opus,
            display_name,
            files: None,
            multi_display: None,
            wake: None,
            udp_input: None,
            gamepad: None,
            game: None,
            max_fps: None,
            adv_key: false,
            cursor: None,
            view_only: false,
            clipboard: true,
            clipboard_sync: false,
            clipboard_pictures: false,
            send_files: false,
        }
    }

    /// Adds (or removes) the `files` object.
    ///
    /// A host only sets this for a viewer that passed the file-permission
    /// check, so the capability is the same decision as the receiver.
    #[must_use]
    pub fn with_files(mut self, files: Option<FilesCapability>) -> Self {
        self.files = files;
        self
    }

    /// Adds (or removes) the `multiDisplay` object.
    #[must_use]
    pub const fn with_multi_display(
        mut self,
        multi_display: Option<MultiDisplayCapability>,
    ) -> Self {
        self.multi_display = multi_display;
        self
    }

    /// Adds (or removes) the `wake` object.
    ///
    /// The caller must only pass interfaces for a trusted device session; the
    /// engine gates it in `session::wake_interfaces`.
    #[must_use]
    pub fn with_wake(mut self, wake: Option<Vec<WakeInterface>>) -> Self {
        self.wake = wake.filter(|interfaces| !interfaces.is_empty());
        self
    }

    /// Adds (or removes) the `udpInput` object.
    ///
    /// The engine sets this only when the session has a sealed OYN2 sender:
    /// unsealed input datagrams are dropped by rule 1 of plan 13.
    #[must_use]
    pub const fn with_udp_input(mut self, udp_input: Option<UdpInputCapability>) -> Self {
        self.udp_input = udp_input;
        self
    }

    /// Adds (or removes) the `gamepad` object.
    ///
    /// The engine sets this only when a working [`crate::GamepadSink`] exists:
    /// advertising pads without one would make a viewer attach a pad that
    /// nothing injects.
    #[must_use]
    pub const fn with_gamepad(mut self, gamepad: Option<GamepadCapability>) -> Self {
        self.gamepad = gamepad;
        self
    }

    /// Adds (or removes) the `game` object.
    ///
    /// The engine sets this only on a host that can offer game mode (the
    /// Windows host, G1).
    #[must_use]
    pub const fn with_game(mut self, game: Option<GameCapability>) -> Self {
        self.game = game;
        self
    }

    /// Sets the `maxFps` number.
    ///
    /// The engine passes the capture output's refresh, capped by what the
    /// encoder can keep up with. A zero is dropped rather than advertised: a
    /// viewer that read it as a ceiling would ask for no frames at all.
    #[must_use]
    pub const fn with_max_fps(mut self, max_fps: Option<u16>) -> Self {
        self.max_fps = match max_fps {
            Some(fps) if fps > 0 => Some(fps),
            _ => None,
        };
        self
    }

    /// Adds (or removes) the `cursor` object.
    ///
    /// The engine sets this only when the platform can read its own cursor:
    /// advertising it without a source would make a viewer wait for a
    /// `cursorUpdate` that never comes.
    #[must_use]
    pub const fn with_cursor(mut self, cursor: Option<oyna_protocol::CursorCapability>) -> Self {
        self.cursor = cursor;
        self
    }

    /// Offers automatic clipboard sync to this session.
    #[must_use]
    pub const fn with_clipboard_sync(mut self, offered: bool) -> Self {
        self.clipboard_sync = offered;
        self
    }

    /// Offer text and pictures under the same session permissions.
    #[must_use]
    pub(crate) fn with_clipboard(mut self, access: crate::ViewerAccess, pictures: bool) -> Self {
        self.clipboard = access.may_eventually_allow(crate::HostAction::ClipboardRead)
            || access.may_eventually_allow(crate::HostAction::ClipboardWrite);
        let offered = self.clipboard && pictures;
        self.with_clipboard_pictures(offered)
    }

    /// Says pictures travel on the clipboard, not only text.
    #[must_use]
    pub const fn with_clipboard_pictures(mut self, offered: bool) -> Self {
        self.clipboard_pictures = offered;
        self
    }

    /// Says this host can send files to this session's viewer.
    #[must_use]
    pub const fn with_send_files(mut self, offered: bool) -> Self {
        self.send_files = offered;
        self
    }

    /// Says this session will receive the advertising key (type 29).
    ///
    /// The engine sets this only for a trusted device session; a one-off,
    /// pinned-code or plain session never sees the object or the packet.
    #[must_use]
    pub const fn with_adv_key(mut self, adv_key: bool) -> Self {
        self.adv_key = adv_key;
        self
    }

    /// Tells a watch-only viewer that it is one. Enforcement stays with
    /// [`crate::ViewerAccess::allows`].
    #[must_use]
    pub const fn with_view_only(mut self, view_only: bool) -> Self {
        self.view_only = view_only;
        self
    }

    /// The complete OYN1 capabilities packet, header included.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        capabilities_packet_with_extras(
            self.width,
            self.height,
            self.audio,
            self.opus,
            self.display_name,
            CapabilityExtras {
                files: self.files,
                multi_display: self.multi_display,
                wake: self.wake.as_deref(),
                udp_input: self.udp_input,
                gamepad: self.gamepad,
                game: self.game,
                max_fps: self.max_fps,
                adv_key: self.adv_key,
                cursor: self.cursor,
                view_only: self.view_only,
                clipboard_denied: !self.clipboard,
                clipboard_sync: self.clipboard_sync,
                clipboard_pictures: self.clipboard_pictures,
                send_files: self.send_files,
                ..CapabilityExtras::default()
            },
        )
    }

    /// The JSON payload without the OYN1 header.
    #[must_use]
    pub fn payload(&self) -> Vec<u8> {
        let packet = self.packet();
        packet
            .get(oyna_protocol::HEADER_SIZE..)
            .unwrap_or_default()
            .to_vec()
    }
}
