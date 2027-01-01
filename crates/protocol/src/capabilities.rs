//! Capability bit flags advertised in `hello`, `helloAck`, and payload flags.
//!
//! The wire stores these as plain bytes; the newtypes keep call sites from
//! comparing magic numbers and give capability gating one spelling.

/// Hello-request flags (payload byte 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HelloFlags(u8);

impl HelloFlags {
    /// Bit 0: ask the host to switch the main display to the requested fps.
    pub const MATCH_REFRESH: Self = Self(0x01);
    /// Bit 1: request OYN2 UDP video; carries the trailing UDP fields.
    pub const UDP: Self = Self(0x02);
    /// Bit 2: the client can derive per-session media keys.
    pub const SESSION_KEYS: Self = Self(0x04);
    /// Bit 3: Dial-and-serve role flip (Phase 2 D1). The dialer serves the stream to the listener.
    pub const ROLE_REVERSE: Self = Self(0x08);
    /// Bit 4: Takeover request (Phase 2 D9 / SC3). Request to take over an existing session.
    pub const TAKEOVER: Self = Self(0x10);
    /// Bit 5: Delay-gradient congestion control supported (Phase 2 D7).
    pub const DELAY_GRADIENT: Self = Self(0x20);
    /// Bit 6: Pre-connect on hover & warm encoder (Phase 2 D8).
    pub const PRECONNECT: Self = Self(0x40);
    /// Bit 7: the viewer asks to join as a controller-only guest (Phase 3
    /// plan 03, P3). Its pads are injected; its mouse, keyboard, clipboard and
    /// files are not.
    pub const CONTROLLER_ONLY: Self = Self(0x80);

    /// Wrap a raw wire byte.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Raw wire byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every bit in `other` is present.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit in `other` is present.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Union without changing the reserved bits already present.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Hello-acknowledgement uplink flags (payload byte 24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AckUplinkFlags(u8);

impl AckUplinkFlags {
    /// Bit 0: the host reads sealed NACK datagrams on its UDP source port.
    pub const NACK: Self = Self(0x01);
    /// Bit 1: the host sealed media with a per-session key.
    pub const SESSION_KEYS: Self = Self(0x02);
    /// Bit 2: Delay-gradient congestion control supported (Phase 2 D7).
    pub const DELAY_GRADIENT: Self = Self(0x04);

    /// Wrap a raw wire byte.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Raw wire byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every bit in `other` is present.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The client may send sealed NACK datagrams to the host sender port.
    #[must_use]
    pub const fn supports_sealed_nack(self) -> bool {
        self.contains(Self::NACK)
    }

    /// The host announced the per-session nonce that follows the flags byte.
    #[must_use]
    pub const fn uses_session_keys(self) -> bool {
        self.contains(Self::SESSION_KEYS)
    }
}

/// Video payload flags (payload byte 8; header flags bit 0 mirrors it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoFlags(u8);

impl VideoFlags {
    /// Bit 0: the access unit is a keyframe.
    pub const KEYFRAME: Self = Self(0x01);

    /// Wrap a raw wire byte.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Raw wire byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether this frame is a keyframe.
    #[must_use]
    pub const fn is_keyframe(self) -> bool {
        self.0 & Self::KEYFRAME.0 != 0
    }
}

/// Mouse button bitmask: the complete held state, not a delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseButtons(u8);

impl MouseButtons {
    /// Left button.
    pub const LEFT: Self = Self(0x01);
    /// Right button.
    pub const RIGHT: Self = Self(0x02);
    /// Middle button.
    pub const MIDDLE: Self = Self(0x04);

    /// Wrap a raw wire byte.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Raw wire byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every button in `other` is held.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no button is held.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Hello flag byte for `match display refresh`.
pub const HELLO_FLAG_MATCH_REFRESH: u8 = HelloFlags::MATCH_REFRESH.bits();
/// Hello flag byte for `request OYN2 UDP`.
pub const HELLO_FLAG_UDP: u8 = HelloFlags::UDP.bits();
/// Hello flag byte for `supports per-session media keys`.
pub const HELLO_SESSION_KEYS: u8 = HelloFlags::SESSION_KEYS.bits();
/// Hello flag byte for dial-and-serve role flip (Phase 2 D1).
pub const HELLO_FLAG_ROLE_REVERSE: u8 = HelloFlags::ROLE_REVERSE.bits();
/// Hello flag byte for session takeover (Phase 2 D9 / SC3).
pub const HELLO_FLAG_TAKEOVER: u8 = HelloFlags::TAKEOVER.bits();
/// Hello flag byte for delay-gradient congestion control (Phase 2 D7).
pub const HELLO_FLAG_DELAY_GRADIENT: u8 = HelloFlags::DELAY_GRADIENT.bits();
/// Hello flag byte for pre-connect on hover & warm encoder (Phase 2 D8).
pub const HELLO_FLAG_PRECONNECT: u8 = HelloFlags::PRECONNECT.bits();
/// Hello flag: the viewer asks to join as a controller-only guest.
pub const HELLO_FLAG_CONTROLLER_ONLY: u8 = HelloFlags::CONTROLLER_ONLY.bits();
/// Hello-ack uplink flag byte for sealed NACK datagrams.
pub const UPLINK_NACK: u8 = AckUplinkFlags::NACK.bits();
/// Hello-ack uplink flag byte for per-session media keys.
pub const SESSION_KEYS: u8 = AckUplinkFlags::SESSION_KEYS.bits();
/// Hello-ack uplink flag byte for delay-gradient congestion control (Phase 2 D7).
pub const UPLINK_DELAY_GRADIENT: u8 = AckUplinkFlags::DELAY_GRADIENT.bits();
/// Video payload flag byte for a keyframe.
pub const VIDEO_FLAG_KEYFRAME: u8 = VideoFlags::KEYFRAME.bits();

/// Capabilities JSON sent by the Windows host.
///
/// This is the exact shape the host emitted before the extraction; the bytes
/// (and serde_json's key order) are unchanged. `--no-opus` or a missing audio
/// route simply omits codecs.
#[must_use]
pub fn capabilities_packet(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
) -> alloc::vec::Vec<u8> {
    capabilities_packet_with_display_name(width, height, audio, opus, "Windows desktop")
}

/// Capabilities JSON with a caller-chosen display name.
///
/// The display id stays `0` and the rest of the document is identical to
/// [`capabilities_packet`].
#[must_use]
pub fn capabilities_packet_with_display_name(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
) -> alloc::vec::Vec<u8> {
    capabilities_packet_with_files(width, height, audio, opus, display_name, None)
}

/// The `files` object a host adds when it accepts file transfers.
///
/// The numbers are the owner-approved limits from plan 06 section C; the field
/// names are what a viewer reads (`"files": {"version": 1, ...}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilesCapability {
    /// File-transfer protocol version this host speaks.
    pub version: u8,
    /// Largest single file in bytes.
    pub max_file_bytes: u64,
    /// Largest sum of all files in one transfer.
    pub max_transfer_bytes: u64,
    /// Most files in one offer.
    pub max_files: u16,
    /// Largest `fileData` body.
    pub chunk: u32,
    /// Credit window: bytes the viewer may have in flight.
    pub window: u32,
}

impl FilesCapability {
    /// The capability matching a receiver's limits.
    #[must_use]
    pub const fn from_limits(limits: crate::files::FileLimits) -> Self {
        Self {
            version: 1,
            max_file_bytes: limits.max_file_bytes,
            max_transfer_bytes: limits.max_transfer_bytes,
            max_files: limits.max_files,
            chunk: limits.chunk,
            window: limits.window,
        }
    }

    /// The JSON object, with the key order the document has always used.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({
            "version": self.version,
            "maxFileBytes": self.max_file_bytes,
            "maxTransferBytes": self.max_transfer_bytes,
            "maxFiles": self.max_files,
            "chunk": self.chunk,
            "window": self.window,
        })
    }
}

/// One interface a sleeping host can be woken on.
///
/// The MAC and the interface's IPv4 subnet broadcast are everything a viewer
/// needs to build a magic packet (plan 17, WK2). The wire form is
/// `{"broadcast":"192.168.1.255","mac":"3c:22:fb:12:34:56"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeInterface {
    /// The interface's hardware address, six bytes.
    pub mac: [u8; 6],
    /// IPv4 subnet broadcast address, four bytes in network order.
    pub broadcast: [u8; 4],
}

impl WakeInterface {
    /// The JSON object for one interface.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({
            "broadcast": format_ipv4(self.broadcast),
            "mac": format_mac(self.mac),
        })
    }
}

/// Capabilities JSON with an optional `files` object.
///
/// Without `files` the bytes are exactly [`capabilities_packet_with_display_name`]'s,
/// so hosts that do not take files stay byte-identical. With it, one extra
/// object appears between `displays` and `frameRateControl` (the document's
/// keys are sorted), and every existing key keeps its value.
#[must_use]
pub fn capabilities_packet_with_files(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    files: Option<FilesCapability>,
) -> alloc::vec::Vec<u8> {
    capabilities_packet_with_options(
        width,
        height,
        audio,
        opus,
        display_name,
        files,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Every optional capabilities object, so call sites do not grow a parameter
/// per plan. An absent field keeps the document byte-identical to the older
/// functions' output.
#[allow(clippy::struct_excessive_bools)] // one flag per wire capability
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent optional capability, not a state machine"
)]
pub struct CapabilityExtras<'a> {
    /// Plan 06 file transfer.
    pub files: Option<FilesCapability>,
    /// Plan 16 extra display streams.
    pub multi_display: Option<crate::streams::MultiDisplayCapability>,
    /// Plan 17 wake details; trusted devices only.
    pub wake: Option<&'a [WakeInterface]>,
    /// Plan 10 input over UDP.
    pub udp_input: Option<crate::input_udp::UdpInputCapability>,
    /// Plan 10 local cursor.
    pub cursor: Option<crate::input_udp::CursorCapability>,
    /// Phase 3 plan 03: this host injects virtual gamepads.
    pub gamepad: Option<crate::gamepad::GamepadCapability>,
    /// Phase 3 plan 02: this host offers Desk/Game session mode.
    pub game: Option<crate::mode::GameCapability>,
    /// Phase 3 plan 08: the highest frame rate this host can produce, which is
    /// the lower of its capture output's refresh and what the encoder can keep
    /// up with at the current resolution. Absent means "no limit known", which
    /// is what an older host says.
    pub max_fps: Option<u16>,
    /// Plan 14 advertising key; trusted device sessions only.
    pub adv_key: bool,
    /// Phase 2 D5: multi-touch and pen support.
    pub touch: bool,
    /// Phase 2 D5: pause control support.
    pub pause: bool,
    /// This viewer may watch but not control. Informational: the host refuses
    /// the input either way, this only lets the viewer say so.
    pub view_only: bool,
    /// Keep legacy builders enabled unless the session denies clipboard access.
    pub clipboard_denied: bool,
    /// Automatic clipboard sync (`CONTROL_CLIPBOARD_SYNC`); only for a paired
    /// device that may read and write this host's clipboard.
    pub clipboard_sync: bool,
    /// The clipboard carries pictures too (type 55).
    pub clipboard_pictures: bool,
    /// The host can send files to this viewer (`CONTROL_RECEIVE_FILES`); only
    /// for a paired device that may exchange files with this host.
    pub send_files: bool,
}

/// Capabilities JSON with an optional `files` object and `wake` details.
#[must_use]
pub fn capabilities_packet_with_files_and_wake(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    files: Option<FilesCapability>,
    wake: Option<&[WakeInterface]>,
) -> alloc::vec::Vec<u8> {
    capabilities_packet_with_options(
        width,
        height,
        audio,
        opus,
        display_name,
        files,
        None,
        wake,
        None,
        None,
        false,
    )
}

/// Capabilities JSON with every optional object this build knows.
#[must_use]
pub fn capabilities_packet_with_extras(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    extras: CapabilityExtras<'_>,
) -> alloc::vec::Vec<u8> {
    let codecs: &[&str] = match (audio, opus) {
        (true, true) => &["pcm", "opus"],
        (true, false) => &["pcm"],
        (false, _) => &[],
    };
    let mut features = serde_json::json!({
        "version": 1,
        "audio": audio,
        "audioCodecs": codecs,
        "clipboard": !extras.clipboard_denied,
        "displays": [{
            "id": 0,
            "name": display_name,
            "width": width,
            "height": height,
        }],
        "frameRateControl": true,
        "heartbeat": true,
    });
    if let Some(map) = features.as_object_mut() {
        if extras.adv_key {
            map.insert(
                alloc::string::String::from("advKey"),
                serde_json::json!({"version": 1}),
            );
        }
        if let Some(files) = extras.files {
            map.insert(alloc::string::String::from("files"), files.json());
        }
        if let Some(multi_display) = extras.multi_display {
            map.insert(
                alloc::string::String::from("multiDisplay"),
                multi_display.json(),
            );
        }
        if extras.view_only {
            map.insert(
                alloc::string::String::from("viewOnly"),
                serde_json::json!(true),
            );
        }
        if extras.clipboard_sync {
            map.insert(
                alloc::string::String::from("clipboardSync"),
                serde_json::json!({"version": 1}),
            );
        }
        if extras.clipboard_pictures {
            map.insert(
                alloc::string::String::from("clipboardPictures"),
                serde_json::json!({"version": 1}),
            );
        }
        if extras.send_files {
            map.insert(
                alloc::string::String::from("sendFiles"),
                serde_json::json!({"version": 1}),
            );
        }
        if extras.pause {
            map.insert(
                alloc::string::String::from("pause"),
                serde_json::json!({"version": 1}),
            );
        }
        if extras.touch {
            map.insert(
                alloc::string::String::from("touch"),
                serde_json::json!({"version": 1}),
            );
        }
        if let Some(udp_input) = extras.udp_input {
            map.insert(alloc::string::String::from("udpInput"), udp_input.json());
        }
        if let Some(cursor) = extras.cursor {
            map.insert(alloc::string::String::from("cursor"), cursor.json());
        }
        if let Some(gamepad) = extras.gamepad {
            map.insert(alloc::string::String::from("gamepad"), gamepad.json());
        }
        if let Some(game) = extras.game {
            map.insert(alloc::string::String::from("game"), game.json());
        }
        if let Some(max_fps) = extras.max_fps.filter(|fps| *fps > 0) {
            map.insert(
                alloc::string::String::from("maxFps"),
                serde_json::json!(max_fps),
            );
        }
        if let Some(interfaces) = extras.wake.filter(|interfaces| !interfaces.is_empty()) {
            let interfaces: alloc::vec::Vec<serde_json::Value> = interfaces
                .iter()
                .map(|interface| interface.json())
                .collect();
            map.insert(
                alloc::string::String::from("wake"),
                serde_json::json!({
                    "version": 1,
                    "interfaces": interfaces,
                }),
            );
        }
    }
    let payload = serde_json::to_vec(&features).unwrap_or_default();
    crate::header::packet(
        crate::header::PacketType::Capabilities.wire_id(),
        0,
        &payload,
    )
}

/// The one place the capabilities document is assembled.
///
/// Keys are inserted in a fixed order and the document is serialised by
/// `serde_json`, so the golden test stays meaningful. An option that is `None`
/// (or an empty wake list) adds nothing: the bytes are identical to the
/// document a host that knows none of these objects sends.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn capabilities_packet_with_options(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    files: Option<FilesCapability>,
    multi_display: Option<crate::streams::MultiDisplayCapability>,
    wake: Option<&[WakeInterface]>,
    udp_input: Option<crate::input_udp::UdpInputCapability>,
    cursor: Option<crate::input_udp::CursorCapability>,
    adv_key: bool,
) -> alloc::vec::Vec<u8> {
    capabilities_packet_with_extras(
        width,
        height,
        audio,
        opus,
        display_name,
        CapabilityExtras {
            files,
            multi_display,
            wake,
            udp_input,
            cursor,
            gamepad: None,
            game: None,
            max_fps: None,
            adv_key,
            touch: false,
            pause: false,
            view_only: false,
            clipboard_denied: false,
            clipboard_sync: false,
            clipboard_pictures: false,
            send_files: false,
        },
    )
}

fn format_ipv4(octets: [u8; 4]) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3])
}

fn format_mac(mac: [u8; 6]) -> alloc::string::String {
    alloc::format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::{HEADER_SIZE, MAX_OYN1_PAYLOAD, PacketType};

    #[test]
    fn hello_flag_constants_match_the_wire_values() {
        assert_eq!(HELLO_FLAG_MATCH_REFRESH, 0x01);
        assert_eq!(HELLO_FLAG_UDP, 0x02);
        assert_eq!(HELLO_FLAG_CONTROLLER_ONLY, 0x80);
        assert_eq!(HELLO_SESSION_KEYS, 0x04);
        assert_eq!(UPLINK_NACK, 0x01);
        assert_eq!(SESSION_KEYS, 0x02);
        assert_eq!(VIDEO_FLAG_KEYFRAME, 0x01);
    }

    #[test]
    fn flags_gate_features_without_guessing_reserved_bits() {
        let flags = HelloFlags::from_bits(0b1100_0111);
        assert!(flags.contains(HelloFlags::UDP));
        assert!(flags.contains(HelloFlags::SESSION_KEYS));
        assert!(flags.intersects(HelloFlags::MATCH_REFRESH.union(HelloFlags::UDP)));
        assert!(!HelloFlags::UDP.contains(HelloFlags::SESSION_KEYS));
        assert_eq!(HelloFlags::UDP.union(HelloFlags::SESSION_KEYS).bits(), 0x06);

        let uplink = AckUplinkFlags::from_bits(UPLINK_NACK | SESSION_KEYS);
        assert!(uplink.supports_sealed_nack());
        assert!(uplink.uses_session_keys());
        assert!(!AckUplinkFlags::default().supports_sealed_nack());

        let video = VideoFlags::from_bits(0xfe);
        assert!(!video.is_keyframe());
        assert!(VideoFlags::from_bits(VIDEO_FLAG_KEYFRAME).is_keyframe());
    }

    #[test]
    fn mouse_buttons_are_a_complete_state() {
        let held = MouseButtons::from_bits(MouseButtons::LEFT.bits() | MouseButtons::MIDDLE.bits());
        assert!(held.contains(MouseButtons::LEFT));
        assert!(held.contains(MouseButtons::MIDDLE));
        assert!(!held.contains(MouseButtons::RIGHT));
        assert!(MouseButtons::default().is_empty());
    }

    #[test]
    fn capabilities_advertise_audio_clipboard_and_display() {
        let packet = capabilities_packet(2560, 1440, true, false);
        assert_eq!(packet[4], PacketType::Capabilities.wire_id());
        let payload: serde_json::Value =
            serde_json::from_slice(&packet[HEADER_SIZE..]).expect("JSON");
        assert_eq!(payload["version"], 1);
        assert_eq!(payload["audio"], true);
        assert_eq!(payload["clipboard"], true);
        assert_eq!(payload["frameRateControl"], true);
        assert_eq!(payload["heartbeat"], true);
        assert_eq!(payload["displays"][0]["width"], 2560);
        assert_eq!(payload["displays"][0]["height"], 1440);
        assert_eq!(payload["displays"][0]["name"], "Windows desktop");
    }

    #[test]
    fn capabilities_list_opus_only_when_the_encoder_exists() {
        let codecs = |audio, opus| {
            let packet = capabilities_packet_with_display_name(1920, 1080, audio, opus, "Test");
            let payload: serde_json::Value =
                serde_json::from_slice(&packet[HEADER_SIZE..]).expect("JSON");
            payload["audioCodecs"].clone()
        };
        assert_eq!(codecs(true, true), serde_json::json!(["pcm", "opus"]));
        assert_eq!(codecs(true, false), serde_json::json!(["pcm"]));
        assert_eq!(codecs(false, true), serde_json::json!([]));
    }

    #[test]
    fn capabilities_packet_stays_below_the_framing_limit() {
        let packet = capabilities_packet(u16::MAX, u16::MAX, true, true);
        let payload_len = usize::try_from(u32::from_be_bytes([
            packet[12], packet[13], packet[14], packet[15],
        ]))
        .expect("fits");
        assert_eq!(packet.len(), HEADER_SIZE + payload_len);
        assert!(payload_len < MAX_OYN1_PAYLOAD);
    }

    #[test]
    fn the_files_object_is_added_only_when_offered() {
        let without = capabilities_packet_with_display_name(1920, 1080, true, true, "Mac");
        let with = capabilities_packet_with_files(
            1920,
            1080,
            true,
            true,
            "Mac",
            Some(FilesCapability::from_limits(
                crate::files::FileLimits::default(),
            )),
        );
        let text = String::from_utf8(with[HEADER_SIZE..].to_vec()).expect("UTF-8");
        // The exact object a viewer parses, with the plan's numbers.
        assert!(
            text.contains(
                "\"files\":{\"chunk\":16384,\"maxFileBytes\":4294967296,\"maxFiles\":256,\
                 \"maxTransferBytes\":17179869184,\"version\":1,\"window\":1048576}"
            ),
            "{text}"
        );
        // The document's key order is sorted, so `files` sits after `displays`
        // and before `frameRateControl`.
        let files_at = text.find("\"files\"").expect("files key");
        assert!(text[..files_at].ends_with("\"width\":1920}],"));
        assert!(text[files_at..].contains("\"frameRateControl\":true"));

        // Without the object the document is unchanged byte for byte.
        let json: serde_json::Value =
            serde_json::from_slice(&without[HEADER_SIZE..]).expect("JSON");
        assert!(json.get("files").is_none());
        assert_ne!(without, with, "the files object is the only difference");
    }

    #[test]
    fn the_wake_object_is_added_only_when_offered_and_pins_its_bytes() {
        let without = capabilities_packet_with_display_name(1920, 1080, true, true, "Mac");
        let with_wake = capabilities_packet_with_files_and_wake(
            1920,
            1080,
            true,
            true,
            "Mac",
            None,
            Some(&[
                WakeInterface {
                    mac: [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56],
                    broadcast: [192, 168, 1, 255],
                },
                WakeInterface {
                    mac: [0x00, 0x1b, 0x63, 0x00, 0x00, 0x01],
                    broadcast: [10, 0, 255, 255],
                },
            ]),
        );
        let text = String::from_utf8(with_wake[HEADER_SIZE..].to_vec()).expect("UTF-8");
        assert!(
            text.contains(
                "\"wake\":{\"interfaces\":[{\"broadcast\":\"192.168.1.255\",\
                 \"mac\":\"3c:22:fb:12:34:56\"},{\"broadcast\":\"10.0.255.255\",\
                 \"mac\":\"00:1b:63:00:00:01\"}],\"version\":1}"
            ),
            "{text}"
        );
        // The document's keys are sorted, so `wake` is the last key.
        assert!(text.contains("\"heartbeat\":true,\"version\":1,\"wake\":{"));
        // An empty slice is the same as offering nothing.
        let empty =
            capabilities_packet_with_files_and_wake(1920, 1080, true, true, "Mac", None, Some(&[]));
        assert_eq!(empty, without, "an empty wake list adds no key");
        // Without the object the document is unchanged byte for byte.
        let plain =
            capabilities_packet_with_files_and_wake(1920, 1080, true, true, "Mac", None, None);
        assert_eq!(plain, without);
    }

    #[test]
    fn the_adv_key_object_is_added_only_when_a_host_will_send_one() {
        let without = capabilities_packet_with_display_name(1920, 1080, true, true, "Mac");
        let with = capabilities_packet_with_extras(
            1920,
            1080,
            true,
            true,
            "Mac",
            CapabilityExtras {
                adv_key: true,
                ..CapabilityExtras::default()
            },
        );
        let text = String::from_utf8(with[HEADER_SIZE..].to_vec()).expect("UTF-8");
        assert!(
            text.starts_with("{\"advKey\":{\"version\":1},"),
            "a trusted session learns the capability: {text}"
        );
        let plain: serde_json::Value =
            serde_json::from_slice(&without[HEADER_SIZE..]).expect("JSON");
        assert!(plain.get("advKey").is_none());
        // Every other key keeps its value.
        let with_json: serde_json::Value =
            serde_json::from_slice(&with[HEADER_SIZE..]).expect("JSON");
        let mut stripped = with_json.clone();
        stripped.as_object_mut().expect("object").remove("advKey");
        assert_eq!(stripped, plain);
    }

    #[test]
    fn clipboard_sync_and_send_files_are_added_only_when_offered() {
        let without = capabilities_packet_with_display_name(1920, 1080, true, true, "Mac");
        let plain: serde_json::Value =
            serde_json::from_slice(&without[HEADER_SIZE..]).expect("JSON");
        assert!(plain.get("clipboardSync").is_none());
        assert!(plain.get("sendFiles").is_none());
        let with = capabilities_packet_with_extras(
            1920,
            1080,
            true,
            true,
            "Mac",
            CapabilityExtras {
                clipboard_sync: true,
                send_files: true,
                ..CapabilityExtras::default()
            },
        );
        let json: serde_json::Value = serde_json::from_slice(&with[HEADER_SIZE..]).expect("JSON");
        assert_eq!(json["clipboardSync"], serde_json::json!({"version": 1}));
        assert_eq!(json["sendFiles"], serde_json::json!({"version": 1}));
    }

    #[test]
    fn touch_and_pause_capabilities_are_added_when_requested() {
        let without = capabilities_packet_with_display_name(1920, 1080, true, true, "Mac");
        let with = capabilities_packet_with_extras(
            1920,
            1080,
            true,
            true,
            "Mac",
            CapabilityExtras {
                touch: true,
                pause: true,
                ..CapabilityExtras::default()
            },
        );
        let plain: serde_json::Value =
            serde_json::from_slice(&without[HEADER_SIZE..]).expect("JSON");
        assert!(plain.get("touch").is_none());
        assert!(plain.get("pause").is_none());

        let with_json: serde_json::Value =
            serde_json::from_slice(&with[HEADER_SIZE..]).expect("JSON");
        assert_eq!(with_json["touch"], serde_json::json!({"version": 1}));
        assert_eq!(with_json["pause"], serde_json::json!({"version": 1}));
    }

    #[test]
    fn the_files_capability_mirrors_the_limits() {
        let limits = crate::files::FileLimits {
            max_files: 4,
            window: 4096,
            ..crate::files::FileLimits::default()
        };
        let capability = FilesCapability::from_limits(limits);
        assert_eq!(capability.version, 1);
        assert_eq!(capability.max_files, 4);
        assert_eq!(capability.window, 4096);
        assert_eq!(capability.chunk, limits.chunk);
        assert_eq!(capability.max_file_bytes, limits.max_file_bytes);
        assert_eq!(capability.max_transfer_bytes, limits.max_transfer_bytes);
    }
}
