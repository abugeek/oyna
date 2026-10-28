//! OPV1 control protocol used by the Windows OrchardStream host.
//!
//! Media can travel over OPV2 UDP (preferred) or OPV1 TCP (fallback). Input,
//! keyframe requests, NACKs, feedback, and timing samples share the TCP
//! connection. All integers are big-endian.

use tokio::io::{AsyncRead, AsyncReadExt};

use orchardpane_transport::opv1;
pub use orchardpane_transport::opv1::{HEADER_SIZE, MAGIC, PacketType};

pub const TYPE_HELLO: u8 = PacketType::Hello.wire_id();
pub const TYPE_ACK: u8 = PacketType::HelloAck.wire_id();
pub const TYPE_VIDEO: u8 = PacketType::Video.wire_id();
pub const TYPE_MOUSE: u8 = PacketType::Mouse.wire_id();
pub const TYPE_KEY: u8 = PacketType::Key.wire_id();
pub const TYPE_CONTROL: u8 = PacketType::Control.wire_id();
pub const TYPE_PING: u8 = PacketType::Ping.wire_id();
pub const TYPE_PONG: u8 = PacketType::Pong.wire_id();
pub const TYPE_NACK: u8 = PacketType::Nack.wire_id();
pub const TYPE_FEEDBACK: u8 = PacketType::Feedback.wire_id();
pub const TYPE_TIMING: u8 = PacketType::Timing.wire_id();
pub const TYPE_CAPABILITIES: u8 = PacketType::Capabilities.wire_id();
pub const TYPE_AUDIO: u8 = PacketType::Audio.wire_id();
pub const TYPE_CLIPBOARD: u8 = PacketType::Clipboard.wire_id();
pub const TYPE_NOTICE: u8 = PacketType::Notice.wire_id();
pub const TYPE_GAMEPAD: u8 = PacketType::Gamepad.wire_id();

pub const VIDEO_FLAG_KEYFRAME: u8 = 1;
pub const HELLO_FLAG_UDP: u8 = 0x02;

/// Hello acknowledgement status used when another client owns the host.
pub const ACK_STATUS_BUSY: u8 = 1;

pub const CONTROL_REQUEST_KEYFRAME: u8 = 1;
pub const CONTROL_SET_BITRATE: u8 = 2;
pub const CONTROL_SET_FPS: u8 = 3;
pub const CONTROL_REQUEST_CAPABILITIES: u8 = 20;
pub const CONTROL_AUDIO: u8 = 21;
pub const CONTROL_CLIPBOARD_READ: u8 = 23;
pub const CLIPBOARD_LIMIT: usize = 65_536;

/// Whether a view-only guest may apply `command`.
///
/// `Some(true)` means the command only affects the guest's own stream or asks
/// for data. `Some(false)` means it can change host/encoder/audio state shared
/// with other viewers. `None` means the host does not know the command; such
/// commands are ignored as before.
#[must_use]
pub fn view_only_control_allowed(command: u8) -> Option<bool> {
    match command {
        // These only affect the requesting viewer's own stream: capabilities
        // describe the host, and a keyframe request helps this viewer recover.
        CONTROL_REQUEST_CAPABILITIES | CONTROL_REQUEST_KEYFRAME => Some(true),
        // These change encoder or audio state (shared with other viewers), or
        // read host clipboard data. Clipboard is also gated by
        // `permission.allow_clipboard`; this explicit denial keeps the policy
        // in one place.
        CONTROL_SET_BITRATE | CONTROL_SET_FPS | CONTROL_AUDIO | CONTROL_CLIPBOARD_READ => {
            Some(false)
        }
        // Unknown commands were already ignored; do not invent a policy for a
        // command this host does not implement.
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Hello {
    pub version: u16,
    pub codec: u8,
    pub flags: u8,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate_kbps: u32,
    pub quality: u8,
    /// Codecs the client can hardware-decode (`orchardpane_transport::codec`
    /// mask). `None` for a client that predates AV1 negotiation.
    pub codec_mask: Option<u8>,
    pub udp_port: Option<u16>,
    pub udp_session: Option<u32>,
}

impl Hello {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 14 {
            return None;
        }
        let version = read_u16(payload, 0)?;
        let codec = payload[2];
        let flags = payload[3];
        let width = read_u16(payload, 4)?;
        let height = read_u16(payload, 6)?;
        let fps = read_u16(payload, 8)?;
        let bitrate_kbps = read_u32(payload, 10)?;
        let quality = payload.get(14).copied().unwrap_or(0);
        let mut udp_port = None;
        let mut udp_session = None;
        if flags & HELLO_FLAG_UDP != 0 {
            udp_port = read_u16(payload, 15);
            udp_session = read_u32(payload, 17);
            if udp_port.is_none() || udp_session.is_none() {
                return None;
            }
        }
        let codec_mask =
            orchardpane_transport::codec::mask_from_hello(payload, flags & HELLO_FLAG_UDP != 0);
        Some(Self {
            version,
            codec,
            flags,
            width,
            height,
            fps,
            bitrate_kbps,
            quality,
            codec_mask,
            udp_port,
            udp_session,
        })
    }

    /// The client asked for per-session media keys (reserved hello flag bit 2).
    pub fn wants_session_keys(self) -> bool {
        self.flags & orchardpane_transport::HELLO_SESSION_KEYS != 0
    }

    pub fn use_udp(self) -> bool {
        self.udp_port.is_some_and(|port| port != 0)
            && self.udp_session.is_some_and(|session| session != 0)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub fn hello_ack(
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
) -> Vec<u8> {
    hello_ack_with_nonce(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        None,
    )
}

/// Like [`hello_ack`], with the host's per-session nonce appended after the uplink
/// flags byte (payload 41 bytes) when the session uses per-session media keys.
#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub fn hello_ack_with_nonce(
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
    session_nonce: Option<&[u8; orchardpane_transport::SESSION_NONCE_LEN]>,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(41);
    payload.push(status);
    payload.push(codec);
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&fps.to_be_bytes());
    payload.extend_from_slice(&display_id.to_be_bytes());
    payload.extend_from_slice(&point_width.to_be_bytes());
    payload.extend_from_slice(&point_height.to_be_bytes());
    payload.push(transport);
    // Windows accepts absolute pointer events in desktop point space.
    payload.push(1);
    payload.extend_from_slice(&udp_source_port.to_be_bytes());
    // Byte 24: UDP uplink capabilities (orchardpane_transport::UPLINK_NACK).
    // Older clients read at most 24 bytes and ignore it.
    payload.push(uplink_flags);
    if let Some(nonce) = session_nonce {
        payload.extend_from_slice(nonce);
    }
    packet(TYPE_ACK, 0, &payload)
}

pub fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    match opv1::encode_packet(PacketType::from_wire(kind), flags, payload) {
        Ok(frame) => frame,
        Err(error) => {
            // An oversized internal payload is a bug or a pathological encoder
            // frame. Drop it instead of desynchronising the stream with a
            // partial header; the writer treats an empty buffer as a no-op.
            tracing::error!(
                kind,
                length = payload.len(),
                %error,
                "dropping an OPV1 packet that does not fit the wire limit"
            );
            Vec::new()
        }
    }
}

/// Audio state chosen by control 21 (PROTOCOL.md "Opus audio negotiation").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    Off = 0,
    Pcm = 1,
    Opus = 2,
}

impl AudioMode {
    /// Value 2 means Opus only when this host encodes it; any other non-zero
    /// value (including ones a future client may send) means PCM.
    pub const fn from_control(value: u32, host_encodes_opus: bool) -> Self {
        match value {
            0 => Self::Off,
            2 if host_encodes_opus => Self::Opus,
            _ => Self::Pcm,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Pcm,
            2 => Self::Opus,
            _ => Self::Off,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Pcm => "pcm",
            Self::Opus => "opus",
        }
    }
}

pub fn capabilities_packet(width: u16, height: u16, audio: bool, opus: bool) -> Vec<u8> {
    let codecs: &[&str] = match (audio, opus) {
        (true, true) => &["pcm", "opus"],
        (true, false) => &["pcm"],
        (false, _) => &[],
    };
    let features = serde_json::json!({
        "version": 1,
        "audio": audio,
        "audioCodecs": codecs,
        "clipboard": true,
        "displays": [{
            "id": 0,
            "name": "Windows desktop",
            "width": width,
            "height": height,
        }],
        "frameRateControl": true,
        "heartbeat": true,
    });
    let payload = serde_json::to_vec(&features).unwrap_or_default();
    packet(TYPE_CAPABILITIES, 0, &payload)
}

pub fn audio_packet(pts_us: u64, sample_rate: u32, channels: u8, pcm: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16 + pcm.len());
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.extend_from_slice(&sample_rate.to_be_bytes());
    payload.push(channels);
    payload.push(1);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(pcm);
    packet(TYPE_AUDIO, 0, &payload)
}

/// OPV1 type 13 with encoding 2: the audio header with the samples per
/// frame in bytes 14-15, then `u16` length-prefixed Opus packets.
pub fn opus_audio_packet(
    pts_us: u64,
    sample_rate: u32,
    channels: u8,
    samples_per_frame: u16,
    frames: &[&[u8]],
) -> Vec<u8> {
    let body: usize = frames.iter().map(|frame| 2 + frame.len()).sum();
    let mut payload = Vec::with_capacity(16 + body);
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.extend_from_slice(&sample_rate.to_be_bytes());
    payload.push(channels);
    payload.push(2);
    payload.extend_from_slice(&samples_per_frame.to_be_bytes());
    for frame in frames {
        payload.extend_from_slice(&u16::try_from(frame.len()).unwrap_or(u16::MAX).to_be_bytes());
        payload.extend_from_slice(frame);
    }
    packet(TYPE_AUDIO, 0, &payload)
}

pub fn clipboard_packet(text: &str) -> Vec<u8> {
    let mut payload = String::new();
    for character in text.chars() {
        if payload.len() + character.len_utf8() > CLIPBOARD_LIMIT {
            break;
        }
        payload.push(character);
    }
    packet(TYPE_CLIPBOARD, 0, payload.as_bytes())
}

pub fn notice_packet(text: &str) -> Vec<u8> {
    packet(TYPE_NOTICE, 0, text.as_bytes())
}

pub fn video_packet(pts_us: u64, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12 + data.len());
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.push(if keyframe { VIDEO_FLAG_KEYFRAME } else { 0 });
    payload.extend_from_slice(&[0, 0, 0]);
    payload.extend_from_slice(data);
    packet(
        TYPE_VIDEO,
        if keyframe { VIDEO_FLAG_KEYFRAME } else { 0 },
        &payload,
    )
}

pub fn timing_packet(
    pts_us: u32,
    capture_host_us: u64,
    send_host_us: u64,
    encode_us: u32,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.extend_from_slice(&capture_host_us.to_be_bytes());
    payload.extend_from_slice(&send_host_us.to_be_bytes());
    payload.extend_from_slice(&encode_us.to_be_bytes());
    packet(TYPE_TIMING, 0, &payload)
}

/// Per-frame host stage durations plus the last completed one-second window.
///
/// The payload layout is specified in `docs/design/opv1-wire.md` §3.10. The
/// first 24 bytes stay identical to [`timing_packet`], so older receivers keep
/// working; the stage tail and the window block are ignored by length-checking
/// readers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimingReport {
    pub capture_us: u32,
    pub encode_us: u32,
    pub send_us: u32,
    /// `[capture, encode, send]` × `[p50, p95, p99]`, in microseconds.
    pub window_percentiles: [[u32; 3]; 3],
    pub window_samples: u32,
}

/// Payload length of a timing packet that carries the stage tail and window.
pub const TIMING_PACKET_WITH_STAGES_LEN: usize = 80;

pub fn timing_packet_with_stages(
    pts_us: u32,
    capture_host_us: u64,
    send_host_us: u64,
    capture_to_send_us: u32,
    report: &TimingReport,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(TIMING_PACKET_WITH_STAGES_LEN);
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.extend_from_slice(&capture_host_us.to_be_bytes());
    payload.extend_from_slice(&send_host_us.to_be_bytes());
    payload.extend_from_slice(&capture_to_send_us.to_be_bytes());
    payload.extend_from_slice(&report.capture_us.to_be_bytes());
    payload.extend_from_slice(&report.encode_us.to_be_bytes());
    payload.extend_from_slice(&report.send_us.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes());
    for stage in report.window_percentiles {
        for percentile in stage {
            payload.extend_from_slice(&percentile.to_be_bytes());
        }
    }
    payload.extend_from_slice(&report.window_samples.to_be_bytes());
    packet(TYPE_TIMING, 0, &payload)
}

pub fn pong_packet(client_send_us: u64, host_recv_us: u64, host_send_us: u64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&client_send_us.to_be_bytes());
    payload.extend_from_slice(&host_recv_us.to_be_bytes());
    payload.extend_from_slice(&host_send_us.to_be_bytes());
    packet(TYPE_PONG, 0, &payload)
}

pub async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header_bytes = [0u8; HEADER_SIZE];
    reader.read_exact(&mut header_bytes).await?;
    let header = opv1::decode_header(&header_bytes).map_err(wire_error)?;
    let length = header.payload_len_usize().map_err(wire_error)?;
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    Ok((header.kind.wire_id(), payload))
}

fn wire_error(error: opv1::Opv1Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, error)
}

#[derive(Debug, Clone, Copy)]
pub struct MouseEvent {
    pub x: u16,
    pub y: u16,
    pub buttons: u8,
    pub action: u8,
    pub scroll_x: i16,
    pub scroll_y: i16,
}

impl MouseEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 12 {
            return None;
        }
        Some(Self {
            x: read_u16(payload, 0)?,
            y: read_u16(payload, 2)?,
            buttons: payload[4],
            action: payload[5],
            scroll_x: read_i16(payload, 8)?,
            scroll_y: read_i16(payload, 10)?,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub down: bool,
    pub keysym: u32,
}

impl KeyEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 6 {
            return None;
        }
        Some(Self {
            down: payload[0] != 0,
            keysym: read_u32(payload, 2)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GamepadEvent {
    pub id: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

impl GamepadEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 13 {
            return None;
        }
        Some(Self {
            id: payload[0],
            buttons: read_u16(payload, 1)?,
            left_trigger: payload[3],
            right_trigger: payload[4],
            left_stick_x: read_i16(payload, 5)?,
            left_stick_y: read_i16(payload, 7)?,
            right_stick_x: read_i16(payload, 9)?,
            right_stick_y: read_i16(payload, 11)?,
        })
    }
}

pub fn gamepad_packet(event: &GamepadEvent) -> Vec<u8> {
    let mut payload = Vec::with_capacity(13);
    payload.push(event.id);
    payload.extend_from_slice(&event.buttons.to_be_bytes());
    payload.push(event.left_trigger);
    payload.push(event.right_trigger);
    payload.extend_from_slice(&event.left_stick_x.to_be_bytes());
    payload.extend_from_slice(&event.left_stick_y.to_be_bytes());
    payload.extend_from_slice(&event.right_stick_x.to_be_bytes());
    payload.extend_from_slice(&event.right_stick_y.to_be_bytes());
    packet(TYPE_GAMEPAD, 0, &payload)
}

#[derive(Debug, Clone, Copy)]
pub struct ControlEvent {
    pub command: u8,
    pub value: u32,
}

impl ControlEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.is_empty() {
            return None;
        }
        Some(Self {
            command: payload[0],
            value: read_u32(payload, 1).unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone)]
pub struct NackEvent {
    pub frame_id: u32,
    pub group_id: u16,
    pub indices: Vec<u8>,
}

impl NackEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 7 {
            return None;
        }
        let frame_id = read_u32(payload, 0)?;
        let group_id = read_u16(payload, 4)?;
        let count = usize::from(payload[6]);
        if count == 0 || payload.len() != 7 + count {
            return None;
        }
        Some(Self {
            frame_id,
            group_id,
            indices: payload[7..].to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FeedbackEvent {
    pub received_packets: u32,
    pub lost_packets: u32,
    pub nack_requests: u32,
    pub fec_recovered_packets: u32,
    pub rtt_ms: u32,
    pub arrival_gap_p95_ms: u32,
    pub decode_queue: u16,
    pub playout_queue: u16,
}

impl FeedbackEvent {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < 28 {
            return None;
        }
        Some(Self {
            received_packets: read_u32(payload, 0)?,
            lost_packets: read_u32(payload, 4)?,
            nack_requests: read_u32(payload, 8)?,
            fec_recovered_packets: read_u32(payload, 12)?,
            rtt_ms: read_u32(payload, 16)?,
            arrival_gap_p95_ms: read_u32(payload, 20)?,
            decode_queue: read_u16(payload, 24)?,
            playout_queue: read_u16(payload, 26)?,
        })
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    let value: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_be_bytes(value))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn read_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    read_u16(bytes, offset).map(|value| i16::from_be_bytes(value.to_be_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_only_control_policy_matches_the_operator_decision() {
        assert_eq!(
            view_only_control_allowed(CONTROL_REQUEST_KEYFRAME),
            Some(true)
        );
        assert_eq!(
            view_only_control_allowed(CONTROL_REQUEST_CAPABILITIES),
            Some(true)
        );
        assert_eq!(view_only_control_allowed(CONTROL_SET_BITRATE), Some(false));
        assert_eq!(view_only_control_allowed(CONTROL_SET_FPS), Some(false));
        assert_eq!(view_only_control_allowed(CONTROL_AUDIO), Some(false));
        // Already gated by `permission.allow_clipboard`; classified as denied
        // for view-only guests so a future refactor cannot accidentally open it.
        assert_eq!(
            view_only_control_allowed(CONTROL_CLIPBOARD_READ),
            Some(false)
        );
    }

    /// RUST-15 regression guard: every `CONTROL_*` constant in this file must
    /// have an explicit view-only decision. The test reads the source so a new
    /// constant cannot be added without updating the policy.
    #[test]
    fn every_control_constant_is_classified_for_view_only() {
        let source = include_str!("protocol.rs");
        let mut controls = Vec::new();
        for line in source.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("pub const CONTROL_") else {
                continue;
            };
            let Some((name, value)) = rest.split_once(": u8 = ") else {
                panic!("CONTROL_{rest} must be declared as `u8 = <literal>`");
            };
            let value: u8 = value
                .trim_end_matches(';')
                .parse()
                .expect("CONTROL_* value is a u8 literal");
            controls.push((name.to_string(), value));
        }
        assert!(
            controls.len() >= 6,
            "expected to find every CONTROL_* constant, found {controls:?}"
        );
        for (name, command) in controls {
            assert!(
                view_only_control_allowed(command).is_some(),
                "CONTROL_{name} ({command}) has no view-only allow/deny decision"
            );
        }
    }

    #[test]
    fn hello_roundtrip_with_udp() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.push(1);
        payload.push(HELLO_FLAG_UDP);
        payload.extend_from_slice(&1920u16.to_be_bytes());
        payload.extend_from_slice(&1080u16.to_be_bytes());
        payload.extend_from_slice(&120u16.to_be_bytes());
        payload.extend_from_slice(&80_000u32.to_be_bytes());
        payload.push(72);
        payload.extend_from_slice(&42000u16.to_be_bytes());
        payload.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        let hello = Hello::parse(&payload).unwrap();
        assert_eq!(hello.width, 1920);
        assert_eq!(hello.fps, 120);
        assert_eq!(hello.udp_port, Some(42000));
        assert!(hello.use_udp());
    }

    #[test]
    fn relative_mouse_deltas_are_signed() {
        let payload = [0xff, 0x88, 0xff, 0xf0, 0, 4, 0, 0, 0, 0, 0, 0];
        let event = MouseEvent::parse(&payload).unwrap();
        assert_eq!(event.action, 4);
        assert_eq!(event.x.cast_signed(), -120);
        assert_eq!(event.y.cast_signed(), -16);
    }

    #[test]
    fn capabilities_advertise_audio_clipboard_and_display() {
        let packet = capabilities_packet(2560, 1440, true, false);
        assert_eq!(packet[4], TYPE_CAPABILITIES);
        let payload: serde_json::Value = serde_json::from_slice(&packet[HEADER_SIZE..]).unwrap();
        assert_eq!(payload["version"], 1);
        assert_eq!(payload["audio"], true);
        assert_eq!(payload["clipboard"], true);
        assert_eq!(payload["frameRateControl"], true);
        assert_eq!(payload["heartbeat"], true);
        assert_eq!(payload["displays"][0]["width"], 2560);
        assert_eq!(payload["displays"][0]["height"], 1440);
    }

    #[test]
    fn capabilities_list_opus_only_when_the_encoder_exists() {
        let codecs = |audio, opus| {
            let packet = capabilities_packet(1920, 1080, audio, opus);
            let payload: serde_json::Value =
                serde_json::from_slice(&packet[HEADER_SIZE..]).unwrap();
            payload["audioCodecs"].clone()
        };
        assert_eq!(codecs(true, true), serde_json::json!(["pcm", "opus"]));
        assert_eq!(codecs(true, false), serde_json::json!(["pcm"]));
        assert_eq!(codecs(false, true), serde_json::json!([]));
    }

    #[test]
    fn audio_control_keeps_older_clients_on_pcm() {
        assert_eq!(AudioMode::from_control(0, true), AudioMode::Off);
        assert_eq!(
            AudioMode::from_control(1, true),
            AudioMode::Pcm,
            "older client"
        );
        assert_eq!(AudioMode::from_control(2, true), AudioMode::Opus);
        assert_eq!(
            AudioMode::from_control(2, false),
            AudioMode::Pcm,
            "no encoder"
        );
        assert_eq!(
            AudioMode::from_control(7, true),
            AudioMode::Pcm,
            "unknown value"
        );
        for mode in [AudioMode::Off, AudioMode::Pcm, AudioMode::Opus] {
            assert_eq!(AudioMode::from_u8(mode as u8), mode);
        }
    }

    #[test]
    fn opus_audio_packet_matches_the_tcp_layout() {
        let packet = opus_audio_packet(1_000, 48_000, 2, 960, &[&[0xFC, 1, 2], &[0xFC]]);
        assert_eq!(packet[4], TYPE_AUDIO);
        let payload = &packet[HEADER_SIZE..];
        assert_eq!(&payload[0..8], &1_000u64.to_be_bytes());
        assert_eq!(&payload[8..12], &48_000u32.to_be_bytes());
        assert_eq!(payload[12], 2);
        assert_eq!(payload[13], 2, "encoding byte");
        assert_eq!(&payload[14..16], &960u16.to_be_bytes());
        assert_eq!(&payload[16..], &[0, 3, 0xFC, 1, 2, 0, 1, 0xFC]);
    }

    #[test]
    fn audio_packet_uses_opv1_audio_header() {
        let pcm = [0x11u8, 0x22, 0x33, 0x44];
        let packet = audio_packet(1_234_567, 48_000, 2, &pcm);
        assert_eq!(packet[4], TYPE_AUDIO);
        let payload = &packet[HEADER_SIZE..];
        assert_eq!(payload.len(), 16 + pcm.len());
        assert_eq!(&payload[0..8], &1_234_567u64.to_be_bytes());
        assert_eq!(&payload[8..12], &48_000u32.to_be_bytes());
        assert_eq!(payload[12], 2);
        assert_eq!(payload[13], 1);
        assert_eq!(&payload[14..16], &[0, 0]);
        assert_eq!(&payload[16..], &pcm);
    }

    #[test]
    fn hello_ack_exposes_udp_sender_source_port() {
        let packet = hello_ack(0, 2, 1280, 720, 60, 7, 2560.0, 1440.0, 1, 42_000, 1);
        let payload = &packet[HEADER_SIZE..];
        assert_eq!(payload.len(), 25);
        assert_eq!(payload[24], 1, "UDP uplink NACK flag");
        assert_eq!(payload[20], 1, "UDP transport flag");
        assert_eq!(payload[21], 1, "Windows input space is desktop points");
        assert_eq!(&payload[22..24], &42_000u16.to_be_bytes());
    }

    #[test]
    fn hello_ack_carries_the_session_nonce_after_the_flags() {
        let nonce = [7u8; 16];
        let packet = hello_ack_with_nonce(
            0,
            1,
            1280,
            720,
            60,
            0,
            1280.0,
            720.0,
            1,
            40_000,
            3,
            Some(&nonce),
        );
        let payload = &packet[HEADER_SIZE..];
        assert_eq!(payload.len(), 41);
        assert_eq!(payload[24], 3, "uplink NACK and session keys");
        assert_eq!(&payload[25..], &nonce);
        let plain = hello_ack(0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 1, 40_000, 1);
        assert_eq!(plain[HEADER_SIZE..].len(), 25, "no nonce unless asked");
    }

    #[test]
    fn hello_flag_bit_two_requests_session_keys() {
        let mut hello = Hello::parse(&[
            0, 1, 1, 0b110, 5, 0, 2, 208, 0, 60, 0, 0, 78, 32, 80, 0, 0, 0, 0, 0, 0, 7, 1,
        ])
        .expect("hello");
        assert!(hello.wants_session_keys());
        hello.flags = 0b010;
        assert!(!hello.wants_session_keys());
    }

    #[test]
    fn nack_roundtrip() {
        let event = NackEvent::parse(&[0, 0, 0, 7, 0, 2, 3, 0, 2, 5]).unwrap();
        assert_eq!(event.frame_id, 7);
        assert_eq!(event.group_id, 2);
        assert_eq!(event.indices, vec![0, 2, 5]);
    }

    #[test]
    fn gamepad_roundtrip() {
        let event = GamepadEvent {
            id: 1,
            buttons: 0x8001,
            left_trigger: 128,
            right_trigger: 255,
            left_stick_x: -12345,
            left_stick_y: 23456,
            right_stick_x: 32000,
            right_stick_y: -32000,
        };
        let packet = gamepad_packet(&event);
        assert_eq!(packet[4], TYPE_GAMEPAD);
        let parsed = GamepadEvent::parse(&packet[HEADER_SIZE..]).unwrap();
        assert_eq!(parsed, event);
    }

    #[test]
    fn timing_packet_with_stages_keeps_the_legacy_prefix() {
        let report = TimingReport {
            capture_us: 900,
            encode_us: 3_500,
            send_us: 120,
            window_percentiles: [
                [1_000, 1_100, 1_200],
                [4_000, 4_300, 4_400],
                [200, 220, 240],
            ],
            window_samples: 58,
        };
        let packet = timing_packet_with_stages(42, 1_000, 9_000, 8_000, &report);
        assert_eq!(packet[4], TYPE_TIMING);
        let Some(payload) = packet.get(HEADER_SIZE..) else {
            panic!("timing packet has no payload");
        };
        assert_eq!(payload.len(), TIMING_PACKET_WITH_STAGES_LEN);
        // The first 24 bytes are the legacy payload, unchanged.
        assert_eq!(&payload[0..4], &42u32.to_be_bytes());
        assert_eq!(&payload[4..12], &1_000u64.to_be_bytes());
        assert_eq!(&payload[12..20], &9_000u64.to_be_bytes());
        assert_eq!(&payload[20..24], &8_000u32.to_be_bytes());
        assert_eq!(&payload[24..28], &900u32.to_be_bytes());
        assert_eq!(&payload[28..32], &3_500u32.to_be_bytes());
        assert_eq!(&payload[32..36], &120u32.to_be_bytes());
        assert_eq!(&payload[36..40], &0u32.to_be_bytes());
        assert_eq!(&payload[40..44], &1_000u32.to_be_bytes());
        assert_eq!(&payload[76..80], &58u32.to_be_bytes());
    }
}
