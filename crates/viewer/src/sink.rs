//! What a shell receives from one session, and the trait it implements.
//!
//! Sessions push; the shell never polls. Every callback runs on a tokio worker
//! thread of the caller's runtime, so an implementation must be cheap and must
//! not block: copy the bytes into the presenter or an `mpsc` channel and
//! return. A callback that panics takes the session down with it and
//! `on_closed` is then not called.

use oyna_protocol::{AudioEncoding, ModeSource, SessionMode};
use oyna_transport::codec::Codec;
use serde::Deserialize;

/// Where the session's video travels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MediaTransport {
    /// OYN1 over the reliable control connection.
    #[default]
    Tcp,
    /// OYN2 over UDP, with FEC, NACK and receiver reports.
    Udp,
}

impl MediaTransport {
    /// Whether video is expected on the OYN1 connection.
    #[must_use]
    pub const fn is_tcp(self) -> bool {
        matches!(self, Self::Tcp)
    }
}

/// Coordinate space of absolute pointer events (`helloAck` byte 21).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum InputSpace {
    /// The encoded video size; a Mac host streams pixels.
    #[default]
    VideoPixels,
    /// The host's desktop points, which can be larger than the stream.
    DesktopPoints,
}

/// What `helloAck` agreed to. Fixed for the life of the session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamInfo {
    /// Encoded width in pixels.
    pub width: u16,
    /// Encoded height in pixels.
    pub height: u16,
    /// Negotiated frame rate.
    pub fps: u16,
    /// The codec the host is encoding with.
    pub codec: Codec,
    /// Whether the control connection is TLS (device or pinned session).
    pub encrypted: bool,
    /// Where video travels.
    pub media: MediaTransport,
    /// Host display id, for a picker.
    pub display_id: u32,
    /// Host desktop size in points, as `helloAck` reported it.
    pub point_width: f32,
    /// Host desktop height in points, as `helloAck` reported it.
    pub point_height: f32,
    /// The space absolute pointer coordinates are in.
    pub input_space: InputSpace,
    /// The host's OYN2 sender port; `0` when the acknowledgement predates it.
    pub udp_source_port: u16,
    /// The host reads sealed UDP NACKs on that port.
    pub uplink_nack: bool,
    /// Whether the TLS session resumed via a session ticket (Phase 2 D8).
    pub tls_resumed: bool,
    /// Connection setup time in milliseconds from TCP start to handshake/hello completion (Phase 2 D8).
    pub connect_duration_ms: u32,
}

impl StreamInfo {
    /// The transport name the Tauri client shows: `tcp`, `tls`, `udp` or
    /// `tls+udp`.
    #[must_use]
    pub const fn transport_name(&self) -> &'static str {
        match (self.encrypted, self.media) {
            (true, MediaTransport::Tcp) => "tls",
            (true, MediaTransport::Udp) => "tls+udp",
            (false, MediaTransport::Udp) => "udp",
            (false, MediaTransport::Tcp) => "tcp",
        }
    }

    /// The width and height absolute pointer events should be scaled to.
    ///
    /// A host that reports desktop points wants input in that space, exactly as
    /// `StreamDescription.inputWidth` in `apple-client-core` does.
    #[must_use]
    pub fn input_size(&self) -> (f32, f32) {
        match self.input_space {
            InputSpace::DesktopPoints if self.point_width > 0.0 && self.point_height > 0.0 => {
                (self.point_width, self.point_height)
            }
            _ => (f32::from(self.width), f32::from(self.height)),
        }
    }
}

/// One encoded access unit, borrowed from the reader's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessUnit<'a> {
    /// Presentation time in microseconds on the session's media epoch. TCP
    /// carries it as `u64`; OYN2 frames carry a `u32` that this crate unwraps
    /// across the 2^32 boundary, so the value only grows.
    pub pts_us: u64,
    /// An IDR or an AV1 keyframe. A decoder must not start on a delta frame.
    pub keyframe: bool,
    /// Annex-B (H.264/HEVC) or OBU (AV1) bytes for one access unit.
    pub data: &'a [u8],
    /// The highest input sequence the host had applied when this frame was
    /// captured, or `None` when the host is not tagging (Phase 3 plan 14 M7).
    ///
    /// The session turns this into an input-to-photon measurement; a shell that
    /// wants to measure to the actual present can call
    /// [`crate::SessionHandle::report_frame_ready`] itself instead.
    pub input_seq: Option<u32>,
}

/// One audio packet, borrowed from the reader's buffer.
///
/// OYN1 audio carries PCM as one body and Opus as length-prefixed packets; one
/// callback is made per Opus packet so a native player never has to split the
/// body itself. OYN2 audio is always one Opus packet per callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPacket<'a> {
    /// Presentation time in microseconds on the same epoch as video.
    pub pts_us: u64,
    /// Sample rate in Hz (48000 for both hosts).
    pub sample_rate: u32,
    /// Channel count (2 for both hosts).
    pub channels: u8,
    /// PCM or Opus.
    pub encoding: AudioEncoding,
    /// Samples per Opus frame from the OYN1 header; `0` when unknown (OYN2).
    pub samples_per_frame: u16,
    /// Interleaved little-endian `i16` PCM, or one Opus packet.
    pub data: &'a [u8],
    /// Frames the jitter buffer declared lost immediately before this one.
    pub lost_before: u32,
}

/// One entry of the host's display list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDisplay {
    /// Id a `select_display` control names.
    pub id: u32,
    /// Name for a picker.
    #[serde(default)]
    pub name: String,
    /// Native width in pixels.
    #[serde(default)]
    pub width: u16,
    /// Native height in pixels.
    #[serde(default)]
    pub height: u16,
}

/// One interface the host can be woken on (the `wake` capability).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostWakeInterface {
    /// Hardware address, `"3c:22:fb:12:34:56"`.
    pub mac: String,
    /// IPv4 subnet broadcast address, `"192.168.1.255"`.
    pub broadcast: String,
}

/// The host's `wake` object, present only on a trusted device session.
///
/// A one-off visitor and an unauthenticated viewer never receive it, so a
/// shell can treat its absence as "this host has not offered wake details".
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostWake {
    /// Document version; currently 1.
    pub version: u32,
    /// Interfaces a magic packet can be sent from.
    pub interfaces: Vec<HostWakeInterface>,
}

/// The host's `capabilities` document, typed.
///
/// The JSON keys are frozen by the hosts (`CAPABILITIES_GOLDEN` in
/// `crates/host`). Unknown keys and fields are ignored, so a newer host is not
/// an error; a missing document is `None` from [`HostFeatures::parse`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(clippy::struct_excessive_bools)] // mirrors the frozen JSON document
pub struct HostFeatures {
    /// Document version.
    pub version: u32,
    /// The host has a running audio source.
    pub audio: bool,
    /// `["pcm"]` or `["pcm", "opus"]`; empty when audio is off.
    pub audio_codecs: Vec<String>,
    /// Text clipboard is available.
    pub clipboard: bool,
    /// The host honours control 3 (set fps).
    pub frame_rate_control: bool,
    /// The host answers pings.
    pub heartbeat: bool,
    /// Displays the host can select.
    pub displays: Vec<HostDisplay>,
    /// Wake-on-LAN details; `None` unless this is a trusted device session.
    pub wake: Option<HostWake>,
    /// The host's file-transfer limits; `None` means this viewer may not send
    /// files (plan 06 section C advertises it only for a permitted device).
    pub files: Option<HostFiles>,
    /// The host accepts input over OYN2 UDP (plan 10); `None` means input stays
    /// on OYN1 types 4 and 5.
    pub udp_input: Option<HostUdpInput>,
    /// The host offers Desk/Game session mode (Phase 3 plan 02); `None` means
    /// the viewer hides the switch and never sends `SET_MODE`.
    pub game: Option<HostGame>,
    /// The host injects virtual pads (Phase 3 plan 03); `None` means a pad this
    /// viewer attaches would go nowhere, so the shell hides its controller UI.
    pub gamepad: Option<HostGamepad>,
    /// The host pushes its clipboard on every copy once the viewer turns sync
    /// on (`CONTROL_CLIPBOARD_SYNC`); offered only to a paired device.
    pub clipboard_sync: Option<HostFeatureVersion>,
    /// Pictures travel on the clipboard too, both ways.
    pub clipboard_pictures: Option<HostFeatureVersion>,
    /// The host can send files to a viewer that says it can receive them
    /// (`CONTROL_RECEIVE_FILES`); offered only to a paired device.
    pub send_files: Option<HostFeatureVersion>,
}

/// A capability object that carries only its protocol version.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostFeatureVersion {
    /// Protocol version; currently 1.
    pub version: u8,
}

impl HostFeatureVersion {
    /// Whether this build speaks the advertised version.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        self.version == 1
    }
}

/// The host's `gamepad` object (Phase 3 plan 03).
///
/// Present only on a host with a working virtual-pad sink, so a viewer that
/// sees it can attach pads and expect rumble back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostGamepad {
    /// Protocol version; currently 1.
    pub version: u8,
    /// Pads the host accepts across all viewers.
    pub max_pads: u8,
}

impl HostGamepad {
    /// Whether this build speaks the advertised version.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        self.version == 1 && self.max_pads > 0
    }
}

/// The host's `game` object (Phase 3 plan 02).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostGame {
    /// Protocol version; currently 1.
    pub version: u8,
}

impl HostGame {
    /// Whether this build speaks the advertised version.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        self.version == 1
    }
}

/// The host's `udpInput` object (plan 10).
///
/// Present only on a session that already has an authenticated OYN2 uplink, so
/// a viewer that sees it can send sealed `InputBatch` datagrams on the media
/// socket and mirror late ones on OYN1 type 28.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostUdpInput {
    /// Protocol version; 1 for kinds 0-3, 2 adds relative motion and gamepad
    /// snapshots (Phase 3 plan 03).
    pub version: u8,
}

impl HostUdpInput {
    /// Whether this build speaks the advertised version.
    ///
    /// Version 2 only adds kinds 4 and 5, so a viewer that sends kinds 0-3
    /// works against either.
    #[must_use]
    pub const fn is_usable(&self) -> bool {
        self.version >= 1 && self.version <= 2
    }

    /// Whether the host accepts the game input kinds (4 and 5).
    #[must_use]
    pub const fn has_game_input(&self) -> bool {
        self.version >= 2
    }
}

/// The host's `files` object: the numbers it enforces on incoming transfers.
///
/// The JSON keys are the frozen capability document's (`"files": {"version":
/// 1, "maxFileBytes": …, "chunk": …}`). The viewer reads them so an offer can
/// be refused locally when it would be refused at the Mac anyway.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostFiles {
    /// File-transfer protocol version this host speaks.
    pub version: u8,
    /// Largest single file in bytes.
    pub max_file_bytes: u64,
    /// Largest sum of all files in one transfer.
    pub max_transfer_bytes: u64,
    /// Most files in one offer.
    pub max_files: u16,
    /// Largest `fileData` body the host accepts.
    pub chunk: u32,
    /// Credit window: bytes the viewer may have in flight.
    pub window: u32,
}

impl HostFiles {
    /// Whether this build knows how to speak the advertised version.
    #[must_use]
    pub const fn is_usable(&self) -> bool {
        self.version == 1 && self.chunk > 0 && self.window > 0
    }
}

impl HostFeatures {
    /// Parse a capabilities payload. `None` when it is not JSON.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        serde_json::from_slice(payload).ok()
    }

    /// Whether the host encodes Opus.
    #[must_use]
    pub fn supports_opus(&self) -> bool {
        self.audio && self.audio_codecs.iter().any(|codec| codec == "opus")
    }

    /// Whether the host sends PCM.
    #[must_use]
    pub fn supports_pcm(&self) -> bool {
        self.audio && self.audio_codecs.iter().any(|codec| codec == "pcm")
    }
}

/// Why a session stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The shell called [`crate::SessionHandle::close`] (or dropped it).
    Closed,
    /// The host closed the connection at a frame boundary.
    HostClosed,
    /// The socket failed, or the host vanished mid-frame.
    Disconnected(String),
    /// Nothing arrived for the stall window, so the link is treated as dead.
    ///
    /// This is the common shape of a Wi-Fi hop or a NAT rebinding: the socket
    /// stays open and no read ever fails, so silence is the only signal. A
    /// resumable drop, like `Disconnected`.
    Stalled,
    /// The host sent bytes that are not OYN1.
    Protocol(String),
}

impl CloseReason {
    /// Whether no error is involved.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        matches!(self, Self::Closed | Self::HostClosed)
    }

    /// The error text, when there is one.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Disconnected(detail) | Self::Protocol(detail) => Some(detail),
            Self::Closed | Self::HostClosed | Self::Stalled => None,
        }
    }

    /// Whether the automatic resumer treats this as a network blip worth a
    /// reconnect.
    ///
    /// A protocol break is not: the peer is misbehaving, so reopening the same
    /// conversation would only repeat it. Everything else that is not a
    /// deliberate close is retried by [`crate::resume`].
    #[must_use]
    pub const fn is_resumable(&self) -> bool {
        matches!(
            self,
            Self::HostClosed | Self::Disconnected(_) | Self::Stalled
        )
    }
}

impl std::fmt::Display for CloseReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => formatter.write_str("the session was closed"),
            Self::HostClosed => formatter.write_str("the host closed the session"),
            Self::Disconnected(detail) => write!(formatter, "the connection was lost: {detail}"),
            Self::Stalled => formatter.write_str("the connection went silent"),
            Self::Protocol(detail) => write!(formatter, "the host broke the protocol: {detail}"),
        }
    }
}

/// Progress of the automatic resume after a drop (plan 18 part A).
///
/// The session is not closed while these arrive: the shell keeps the last
/// frame and must not replace it until the first keyframe of the new link (the
/// viewer asks for an IDR at once, so that is the first frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeProgress {
    /// The next attempt is scheduled.
    Resuming {
        /// 1 for the first attempt after this drop.
        attempt: u32,
        /// How long the viewer waits before it dials.
        delay_ms: u64,
    },
    /// The session is back.
    Resumed {
        /// Time since the drop was noticed, including the failed attempts.
        downtime_ms: u64,
    },
}

impl std::fmt::Display for ResumeProgress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resuming { attempt, delay_ms } => {
                write!(formatter, "resuming in {delay_ms} ms (attempt {attempt})")
            }
            Self::Resumed { downtime_ms } => write!(formatter, "resumed after {downtime_ms} ms"),
        }
    }
}

/// The shell's side of a session.
///
/// All methods have do-nothing defaults, so a shell implements the events it
/// consumes. They are called from the session's reader tasks; see the module
/// documentation for the blocking rule.
pub trait SessionSink: Send + Sync {
    /// A connection is open and the host's geometry is known. Called before any
    /// video, audio or capabilities callback of that connection.
    ///
    /// Called once for a session that never drops, and again after a resume
    /// (the values are usually identical; a host that renegotiated a codec or
    /// a display reports the new ones).
    fn on_info(&self, _info: &StreamInfo) {}

    /// One encoded access unit, in decode order.
    fn on_video(&self, _frame: AccessUnit<'_>) {}

    /// One audio packet, on the same clock as video.
    fn on_audio(&self, _packet: AudioPacket<'_>) {}

    /// The host's clipboard text, after a read request or a change.
    fn on_clipboard(&self, _text: &str) {}

    /// The host copied something while clipboard sync is on. The shell writes
    /// it to the local clipboard without showing anything; the default treats
    /// it like [`SessionSink::on_clipboard`] for shells that predate sync.
    fn on_clipboard_sync(&self, text: &str) {
        self.on_clipboard(text);
    }

    /// Whether this shell can put a picture on its own clipboard. The host only
    /// sends one to a viewer that says yes.
    fn takes_clipboard_pictures(&self) -> bool {
        false
    }

    /// The host's clipboard holds a picture: one PNG or JPEG file that passed
    /// [`oyna_protocol::clipboard_picture_info`]. `sync` is `true` when the host
    /// sent it on its own, `false` when it answers a read request.
    ///
    /// Called on the reader's task, so decode it somewhere else.
    fn on_clipboard_picture(&self, _picture: &[u8], _sync: bool) {}

    /// A short message the host person should see (for example a failed
    /// clipboard write on the host).
    fn on_notice(&self, _text: &str) {}

    /// The host's capabilities document, once per request and once at connect.
    fn on_capabilities(&self, _features: &HostFeatures) {}

    /// The host asked a pad's motors to run (Phase 3 plan 03).
    ///
    /// `low` is the large motor and `high` the small one, both `0..=65535`.
    /// `(0, 0)` is a stop: the host sent one, or its ttl passed without a
    /// refresh, so a lost "stop" never leaves a pad buzzing. Called from the
    /// session's tasks, so it must not block.
    fn on_rumble(&self, _pad: u8, _low: u16, _high: u16) {}

    /// The session mode changed, and the host confirmed it (Phase 3 plan 02).
    ///
    /// The shell applies its Desk/Game settings from here, not from its own
    /// request: the host runs the same rule table and answers with the same
    /// command, so both ends switch on the same frame boundary. `source` says
    /// why, which is what the "Game mode" chip and its Undo action need.
    ///
    /// Never called on a host without the `game` capability, and never for a
    /// mode the host did not confirm.
    fn on_mode(&self, _mode: SessionMode, _source: ModeSource) {}

    /// The game on the host took the mouse, or gave it back (Phase 3 plan 07
    /// M6).
    ///
    /// `captured` is true when the host's cursor is hidden *and* confined to a
    /// region smaller than its display, which is what a first-person game does
    /// when it takes the mouse for aiming. In game mode the shell locks the
    /// pointer on the next click into the video and gives it back when this
    /// turns false. A manual toggle still wins.
    ///
    /// Never called on a host without the `cursor` capability, and only when the
    /// state changes.
    fn on_cursor_captured(&self, _captured: bool) {}

    /// The automatic resume made progress after a network blip.
    ///
    /// Called on the resumer's task, before the session's tasks exist again, so
    /// it must not block. `on_closed` is *not* called for a drop this recovers
    /// from: the session never ended from the shell's point of view.
    fn on_resume(&self, _progress: &ResumeProgress) {}

    /// Called exactly once when the session really ends.
    ///
    /// A network blip that the resumer recovers from does not call this. When
    /// the resume budget is spent, this carries the reason the link dropped;
    /// when a resume is refused for a reason no retry can change, it carries a
    /// [`CloseReason::Disconnected`] with the error's text.
    fn on_closed(&self, _reason: &CloseReason) {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_sync_and_send_files_are_read_only_when_offered() {
        let plain = HostFeatures::parse(br#"{"version":1,"clipboard":true}"#).unwrap();
        assert_eq!(plain.clipboard_sync, None);
        assert_eq!(plain.send_files, None);

        let paired = HostFeatures::parse(
            br#"{"version":1,"clipboard":true,"clipboardSync":{"version":1},"sendFiles":{"version":1}}"#,
        )
        .unwrap();
        assert!(
            paired
                .clipboard_sync
                .is_some_and(HostFeatureVersion::is_usable)
        );
        assert!(paired.send_files.is_some_and(HostFeatureVersion::is_usable));
    }
}
