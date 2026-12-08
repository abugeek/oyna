//! Initial session handshake: hello/resume parsing, version check, power
//! assertion hold, and codec negotiation.

use std::net::SocketAddr;
use std::sync::Arc;

use oyna_protocol::{
    self as protocol, ACK_STATUS_BAD_REQUEST, ACK_STATUS_UNSUPPORTED, Hello, TYPE_HELLO,
};
use oyna_transport::codec::{self, ClientRequest};
use tokio::io::{AsyncRead, ReadHalf};
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::backend::Backends;
use crate::power::PowerHold;
use crate::resume::ResumeTokenStore;
use crate::takeover::ActiveSessionInfo;

use super::{TrustSync, read_packet, send_ack};

/// Result of a completed client handshake and codec negotiation.
pub(super) struct NegotiatedSession {
    pub(super) hello: Hello,
    pub(super) is_resumed: bool,
    pub(super) codec: u8,
    pub(super) _power: Option<PowerHold>,
}

/// Reads the initial `Hello` or `ResumeRequest`, validates protocol version,
/// acquires the idle-sleep power hold, and selects a common video codec.
#[allow(clippy::too_many_arguments)]
pub(super) async fn negotiate_session<S>(
    read_half: &mut ReadHalf<S>,
    packet_tx: &mpsc::Sender<Vec<u8>>,
    peer: SocketAddr,
    backends: &Backends,
    access: &mut ViewerAccess,
    trust: Option<&TrustSync>,
    resume_tokens: Option<&Arc<ResumeTokenStore>>,
    session_info: Option<&ActiveSessionInfo>,
    initial_hello: Option<Hello>,
) -> Result<NegotiatedSession, String>
where
    S: AsyncRead + Unpin,
{
    let (hello, is_resumed) = if let Some(h) = initial_hello {
        (h, false)
    } else {
        let (kind, payload) = read_packet(read_half)
            .await
            .map_err(|error| format!("read hello or resume: {error}"))?;
        match kind {
            TYPE_HELLO => {
                let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
                (hello, false)
            }
            protocol::TYPE_RESUME => {
                let resume = oyna_protocol::ResumeRequest::decode(&payload)
                    .map_err(|error| format!("malformed resume request: {error}"))?;
                let peer_key = trust
                    .map(|t| t.peer_key)
                    .or_else(|| session_info.map(|i| i.peer_key));
                let valid = resume_tokens.is_some_and(|tokens| {
                    peer_key.is_some_and(|key| tokens.verify_and_consume(&resume.token, &key))
                });
                if !valid {
                    send_ack(
                        packet_tx,
                        ACK_STATUS_BAD_REQUEST,
                        1,
                        0,
                        0,
                        0,
                        0,
                        0.0,
                        0.0,
                        0,
                        0,
                        0,
                    )
                    .await;
                    return Err("invalid or expired resume token".to_string());
                }
                tracing::info!(%peer, "fast resume token accepted; restoring session");
                let hello = Hello {
                    version: 1,
                    codec: 0,
                    flags: resume.flags,
                    width: 0,
                    height: 0,
                    fps: 0,
                    bitrate_kbps: 0,
                    quality: 0,
                    codec_mask: None,
                    udp_port: resume.udp_port,
                    udp_session: resume.udp_session,
                };
                (hello, true)
            }
            other => return Err(format!("expected hello or resume, got packet type {other}")),
        }
    };
    tracing::info!(
        version = hello.version,
        codec = hello.codec,
        flags = hello.flags,
        requested_width = hello.width,
        requested_height = hello.height,
        requested_fps = hello.fps,
        bitrate_kbps = hello.bitrate_kbps,
        quality = hello.quality,
        udp = hello.use_udp(),
        is_resumed,
        "client session initialized"
    );
    // Phase 3 plan 03 (P3): a viewer that asked to join as a controller-only
    // guest gets pads and nothing else, whatever the rest of its access says.
    if hello.is_controller_only() {
        access.mark_controller_only();
        tracing::info!(%peer, "controller-only guest: pads only, no desktop input");
    }
    if hello.version != 1 {
        send_ack(
            packet_tx,
            ACK_STATUS_BAD_REQUEST,
            1,
            0,
            0,
            0,
            0,
            0.0,
            0.0,
            0,
            0,
            0,
        )
        .await;
        return Err(format!("unsupported protocol version {}", hello.version));
    }
    let host_codecs = backends.display.codecs();
    // Plan 17 WK1: a viewer is being served from here on, so this machine must
    // not idle-sleep. The guard is created after the hello (an idle TCP socket
    // that never speaks OYN1 must not keep a Mac awake) and dropped on every
    // return path below, including the error ones.
    let power = backends
        .power
        .as_ref()
        .map(crate::power::SessionPower::hold);
    let chosen = if is_resumed && hello.codec == 0 {
        codec::select(
            ClientRequest {
                desired_wire: 1,
                mask: Some(0xff),
            },
            host_codecs,
        )
    } else {
        codec::select(
            ClientRequest {
                desired_wire: hello.codec,
                mask: hello.codec_mask,
            },
            host_codecs,
        )
    };
    let Some(chosen) = chosen else {
        send_ack(
            packet_tx,
            ACK_STATUS_UNSUPPORTED,
            1,
            0,
            0,
            0,
            0,
            0.0,
            0.0,
            0,
            0,
            0,
        )
        .await;
        return Err(format!(
            "no common codec: client asked for {} (mask {:?}), host encodes {}",
            hello.codec,
            hello.codec_mask,
            host_codecs.txt_list()
        ));
    };
    let codec = chosen.wire_id();
    tracing::info!(%peer, codec = chosen.name(), "session codec selected");

    Ok(NegotiatedSession {
        hello,
        is_resumed,
        codec,
        _power: power,
    })
}
