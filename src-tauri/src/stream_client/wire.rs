use super::HELLO_FLAG_UDP;
use super::TYPE_CONTROL;
use super::TYPE_GAMEPAD;
use super::TYPE_HELLO;
use super::TYPE_KEY;
use super::TYPE_MOUSE;
use super::TYPE_PING;
use super::metrics::MetricsHandle;
use super::metrics::StreamInfo;
use super::metrics::TimingSample;
use super::{TYPE_PONG, TYPE_TIMING};
use orchardpane_transport::HELLO_ACK_UPLINK_OFFSET;
use orchardpane_transport::SESSION_KEYS;
use orchardpane_transport::SESSION_NONCE_LEN;
use orchardpane_transport::UPLINK_NACK;
use orchardpane_transport::codec;
use orchardpane_transport::latency::StagePercentiles;
use orchardpane_transport::opv1;
use orchardpane_transport::opv1::PacketType;
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;
pub(super) fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    match opv1::encode_packet(PacketType::from_wire(kind), flags, payload) {
        Ok(frame) => frame,
        Err(error) => {
            // Internal payloads are bounded; an oversized one is dropped rather
            // than sent with a partial header (the writer treats empty as a
            // no-op).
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

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub(super) fn hello_packet(
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    codec: u8,
    quality_percent: u8,
    flags: u8,
    udp_port: Option<u16>,
    udp_session: u32,
    codec_mask: Option<u8>,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(if udp_port.is_some() { 22 } else { 16 });
    payload.extend_from_slice(&1u16.to_be_bytes()); // protocol version
    payload.push(codec); // 1 = H.264 Annex-B, 2 = HEVC Annex-B, 3 = AV1 OBUs
    payload.push(if udp_port.is_some() {
        flags | HELLO_FLAG_UDP
    } else {
        flags
    });
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&fps.to_be_bytes());
    payload.extend_from_slice(&bitrate_kbps.to_be_bytes());
    // Optional v1 trailing byte: 0 = host default, otherwise 50...95.
    payload.push(quality_percent.min(95));
    if let Some(port) = udp_port {
        payload.extend_from_slice(&port.to_be_bytes());
        payload.extend_from_slice(&udp_session.to_be_bytes());
    }
    // Optional trailing codec mask (see `orchardpane_transport::codec`). Older
    // hosts ignore it and honour the desired-codec byte.
    if let Some(mask) = codec_mask {
        payload.push(mask);
    }
    packet(TYPE_HELLO, 0, &payload)
}

pub(super) fn codec_name(id: u8) -> &'static str {
    match id {
        codec::WIRE_AV1 => "av1",
        codec::WIRE_HEVC => "hevc",
        _ => "h264",
    }
}

pub(super) static CLIENT_CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();

pub(super) fn client_monotonic_us() -> u64 {
    let origin = CLIENT_CLOCK_ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Converts a measured duration to whole microseconds, saturating.
pub(super) fn micros_u32(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

pub(super) fn ping_packet(client_send_us: u64) -> Vec<u8> {
    packet(TYPE_PING, 0, &client_send_us.to_be_bytes())
}

pub(super) fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

pub(super) fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

pub(super) fn handle_metrics_packet(metrics: &MetricsHandle, kind: u8, payload: &[u8]) -> bool {
    match kind {
        TYPE_PONG if payload.len() >= 24 => {
            let (Some(client_send), Some(host_recv), Some(host_send)) = (
                read_u64(payload, 0),
                read_u64(payload, 8),
                read_u64(payload, 16),
            ) else {
                return true;
            };
            let client_recv = client_monotonic_us();
            metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_pong(client_send, host_recv, host_send, client_recv);
            true
        }
        TYPE_TIMING if payload.len() >= 24 => {
            let (Some(pts_us), Some(capture_host_us), Some(send_host_us)) = (
                read_u32(payload, 0),
                read_u64(payload, 4),
                read_u64(payload, 12),
            ) else {
                return true;
            };
            let host_stages = if payload.len() >= 40 {
                match (
                    read_u32(payload, 24),
                    read_u32(payload, 28),
                    read_u32(payload, 32),
                ) {
                    (Some(capture_us), Some(encode_us), Some(send_us)) => {
                        Some([capture_us, encode_us, send_us])
                    }
                    _ => None,
                }
            } else {
                None
            };
            let mut state = metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if payload.len() >= 80 {
                let mut window = [StagePercentiles::default(); 3];
                for (index, slot) in window.iter_mut().enumerate() {
                    let base = 40 + index * 12;
                    let (Some(p50), Some(p95), Some(p99)) = (
                        read_u32(payload, base),
                        read_u32(payload, base + 4),
                        read_u32(payload, base + 8),
                    ) else {
                        continue;
                    };
                    *slot = StagePercentiles {
                        p50_us: p50,
                        p95_us: p95,
                        p99_us: p99,
                        samples: 0,
                    };
                }
                let samples = u64::from(read_u32(payload, 76).unwrap_or(0));
                state.record_host_window(window, samples);
            }
            state.record_timing(TimingSample {
                pts_us,
                capture_host_us,
                send_host_us,
                host_stages,
            });
            true
        }
        _ => false,
    }
}

pub(super) struct ParsedAck {
    pub(super) info: StreamInfo,
    pub(super) udp: bool,
    /// UDP source port of the host sender. The client punches this port from
    /// the same socket that carries media so NAT/AP return state is opened.
    pub(super) udp_source_port: u16,
    /// The host reads sealed NACK datagrams on `udp_source_port`
    /// (hello-ack byte 24 bit 0). Older hosts send a 24-byte ACK.
    pub(super) uplink_nack: bool,
    /// The host's per-session key nonce (hello-ack byte 24 bit 1, then 16 bytes).
    pub(super) session_nonce: Option<[u8; SESSION_NONCE_LEN]>,
}

pub(super) fn parse_ack(payload: &[u8]) -> Result<ParsedAck, String> {
    if payload.len() < 20 {
        return Err(format!("short hello ack ({} bytes)", payload.len()));
    }
    let status = payload[0];
    if status != 0 {
        let reason = match status {
            1 => "the host is already streaming to another client",
            2 => "the host could not start the requested codec",
            _ => "the host rejected the request",
        };
        return Err(reason.to_string());
    }
    let width = u16::from_be_bytes([payload[2], payload[3]]);
    let height = u16::from_be_bytes([payload[4], payload[5]]);
    let fps = u16::from_be_bytes([payload[6], payload[7]]);
    let display_id = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let point_width = f32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let point_height = f32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
    let udp = payload.get(20).copied() == Some(1);
    let udp_source_port = if udp && payload.len() >= 24 {
        u16::from_be_bytes([payload[22], payload[23]])
    } else {
        0
    };
    let uplink_nack = udp_source_port != 0
        && payload
            .get(HELLO_ACK_UPLINK_OFFSET)
            .is_some_and(|flags| flags & UPLINK_NACK != 0);

    let session_nonce = if udp_source_port != 0
        && payload
            .get(HELLO_ACK_UPLINK_OFFSET)
            .is_some_and(|flags| flags & SESSION_KEYS != 0)
    {
        let start = HELLO_ACK_UPLINK_OFFSET + 1;
        let bytes = payload
            .get(start..start + SESSION_NONCE_LEN)
            .ok_or_else(|| "hello ack announces session keys but carries no nonce".to_string())?;
        let mut nonce = [0u8; SESSION_NONCE_LEN];
        nonce.copy_from_slice(bytes);
        Some(nonce)
    } else {
        None
    };

    Ok(ParsedAck {
        info: StreamInfo {
            width,
            height,
            fps,
            display_id,
            point_width,
            point_height,
            pointer_in_points: payload.get(21).copied() == Some(1),
            codec: codec_name(payload[1]).to_string(),
            transport: if udp { "udp" } else { "tcp" }.to_string(),
        },
        udp,
        udp_source_port,
        uplink_nack,
        session_nonce,
    })
}

/// Sends a one-byte punch from the client's media socket to the host sender.
///
/// Without this, some NATs and wireless APs drop the first unsolicited
/// host-to-client datagram. Sending before the host starts streaming makes the
/// return path look like a reply to an existing flow.
pub(super) async fn send_udp_punch(socket: &UdpSocket, host: SocketAddr) -> Result<(), String> {
    for _ in 0..3 {
        socket
            .send_to(&[0u8], host)
            .await
            .map_err(|error| format!("UDP punch to {host}: {error}"))?;
    }
    Ok(())
}

pub(super) async fn read_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<(u8, Vec<u8>, u32), String> {
    let mut header_bytes = [0u8; opv1::HEADER_SIZE];
    reader
        .read_exact(&mut header_bytes)
        .await
        .map_err(|e| format!("read header: {e}"))?;
    let header = opv1::decode_header(&header_bytes)
        .map_err(|error| format!("host sent an invalid OPV1 frame: {error}"))?;
    let length = header
        .payload_len_usize()
        .map_err(|error| format!("host sent an invalid OPV1 frame: {error}"))?;
    let payload_start = Instant::now();
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("read payload: {e}"))?;
    let recv_us = u32::try_from(payload_start.elapsed().as_micros()).unwrap_or(u32::MAX);
    Ok((header.kind.wire_id(), payload, recv_us))
}

/// Outcome of one bounded peer read.
#[derive(Debug)]
pub(super) enum PeerRead {
    Packet(u8, Vec<u8>, u32),
    /// No byte arrived within the idle deadline.
    Idle,
    Cancelled,
}

/// Reads one packet with an idle deadline and cancellation.
///
/// Every await on the peer's socket goes through this helper so a silent or
/// half-open connection can never block a reader task forever.
pub(super) async fn read_packet_bounded<R: AsyncRead + Unpin>(
    reader: &mut R,
    cancel: &CancellationToken,
    idle: Duration,
) -> Result<PeerRead, String> {
    let read = tokio::time::timeout(idle, read_packet(reader));
    tokio::select! {
        biased;
        () = cancel.cancelled() => Ok(PeerRead::Cancelled),
        result = read => match result {
            Ok(Ok((kind, payload, recv_us))) => Ok(PeerRead::Packet(kind, payload, recv_us)),
            Ok(Err(error)) => Err(error),
            Err(_elapsed) => Ok(PeerRead::Idle),
        },
    }
}

pub(super) fn mouse_packet(
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&scroll_x.to_be_bytes());
    payload.extend_from_slice(&scroll_y.to_be_bytes());
    packet(TYPE_MOUSE, 0, &payload)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub(super) fn gamepad_packet(
    id: u8,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(13);
    payload.push(id);
    payload.extend_from_slice(&buttons.to_be_bytes());
    payload.push(left_trigger);
    payload.push(right_trigger);
    payload.extend_from_slice(&left_stick_x.to_be_bytes());
    payload.extend_from_slice(&left_stick_y.to_be_bytes());
    payload.extend_from_slice(&right_stick_x.to_be_bytes());
    payload.extend_from_slice(&right_stick_y.to_be_bytes());
    packet(TYPE_GAMEPAD, 0, &payload)
}

pub(super) fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(u8::from(down));
    payload.push(0);
    payload.extend_from_slice(&keysym.to_be_bytes());
    packet(TYPE_KEY, 0, &payload)
}

pub(super) fn control_packet(command: u8, value: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(5);
    payload.push(command);
    payload.extend_from_slice(&value.to_be_bytes());
    packet(TYPE_CONTROL, 0, &payload)
}
