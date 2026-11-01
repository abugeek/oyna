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
/// Hello-ack uplink flag byte for sealed NACK datagrams.
pub const UPLINK_NACK: u8 = AckUplinkFlags::NACK.bits();
/// Hello-ack uplink flag byte for per-session media keys.
pub const SESSION_KEYS: u8 = AckUplinkFlags::SESSION_KEYS.bits();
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
    capabilities_packet_full(width, height, audio, opus, display_name, files, None)
}

/// Every optional capabilities object, so call sites do not grow a parameter
/// per plan. An absent field keeps the document byte-identical to the older
/// functions' output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapabilityExtras {
    /// Plan 06 file transfer.
    pub files: Option<FilesCapability>,
    /// Plan 16 extra display streams.
    pub multi_display: Option<crate::streams::MultiDisplayCapability>,
    /// Plan 10 input over UDP.
    pub udp_input: Option<crate::input_udp::UdpInputCapability>,
    /// Plan 10 local cursor.
    pub cursor: Option<crate::input_udp::CursorCapability>,
}

/// Capabilities JSON for the given extras. Keys appear in a fixed order so the
/// golden test stays meaningful.
#[must_use]
pub fn capabilities_packet_with_extras(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    extras: CapabilityExtras,
) -> alloc::vec::Vec<u8> {
    let packet = capabilities_packet_full(
        width,
        height,
        audio,
        opus,
        display_name,
        extras.files,
        extras.multi_display,
    );
    if extras.udp_input.is_none() && extras.cursor.is_none() {
        return packet;
    }
    let mut features: serde_json::Value =
        serde_json::from_slice(&packet[crate::header::HEADER_SIZE..]).unwrap_or_default();
    if let Some(map) = features.as_object_mut() {
        if let Some(udp_input) = extras.udp_input {
            map.insert(alloc::string::String::from("udpInput"), udp_input.json());
        }
        if let Some(cursor) = extras.cursor {
            map.insert(alloc::string::String::from("cursor"), cursor.json());
        }
    }
    let payload = serde_json::to_vec(&features).unwrap_or_default();
    crate::header::packet(
        crate::header::PacketType::Capabilities.wire_id(),
        0,
        &payload,
    )
}

/// Capabilities JSON with every optional object this build knows.
///
/// Existing callers use the narrower functions above; this one exists so plan
/// 16's `multiDisplay` (and any later object) can be added without growing the
/// argument list of every call site. An absent object leaves the document
/// byte-identical to the older functions' output.
#[must_use]
pub fn capabilities_packet_full(
    width: u16,
    height: u16,
    audio: bool,
    opus: bool,
    display_name: &str,
    files: Option<FilesCapability>,
    multi_display: Option<crate::streams::MultiDisplayCapability>,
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
        "clipboard": true,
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
        if let Some(files) = files {
            map.insert(alloc::string::String::from("files"), files.json());
        }
        if let Some(multi_display) = multi_display {
            map.insert(
                alloc::string::String::from("multiDisplay"),
                multi_display.json(),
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::{HEADER_SIZE, MAX_OYN1_PAYLOAD, PacketType};

    #[test]
    fn hello_flag_constants_match_the_wire_values() {
        assert_eq!(HELLO_FLAG_MATCH_REFRESH, 0x01);
        assert_eq!(HELLO_FLAG_UDP, 0x02);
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
