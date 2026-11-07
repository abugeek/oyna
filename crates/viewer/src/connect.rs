//! Opening a session: TCP, device TLS or a pinned pairing code, the OYN1 hello
//! exchange, codec fallback, and the OYN2 socket.
//!
//! The bytes are the Tauri client's bytes. `hello` is built by
//! [`oyna_protocol::Hello`] (the same encoder the hosts' tests pin), the codec
//! fallback ladder is `oyna_transport::codec::fallback_after_reject`, and a
//! refusal status maps to a [`ViewerError`] whose text the existing
//! `ui/src/lib/connectError.ts` still recognises.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oyna_device::{
    Accepted, DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest,
    connect_legacy, connect_once, connect_session,
};
use oyna_pairing::{PairingKey, open_paired};
use oyna_protocol::{
    ACK_STATUS_UNSUPPORTED, HELLO_FLAG_MATCH_REFRESH, HELLO_FLAG_PRECONNECT,
    HELLO_FLAG_ROLE_REVERSE, HELLO_SESSION_KEYS, Hello, HelloAck, SESSION_NONCE_LEN, TYPE_ACK,
};
use oyna_transport::codec::{self, Codec, CodecSet};
use oyna_transport::{Receiver, UPLINK_NACK};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};

use crate::error::{Rejection, ViewerError};
use crate::resume::ResumePolicy;
use crate::session::{self, BoxedStream, OpenedSession, SessionHandle, UdpSession};
use crate::sink::{InputSpace, MediaTransport, SessionSink, StreamInfo};
use crate::tcp_reader::read_hello_ack;

/// How long a TCP connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the host may take to answer `hello`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// A one-off request may wait for a person to approve it on another device, so
/// it gets the approval lifetime instead of the normal budget.
const ONE_OFF_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(150);
/// How long the long-code TLS handshake may take, matching the Tauri client.
const PINNED_TIMEOUT: Duration = Duration::from_secs(15);

/// How the viewer authenticates the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// Plain OYN1: no TLS, no identity. Only a host that accepts anyone.
    Plain,
    /// Trusted-device TLS with this viewer's identity. Falls back to
    /// [`Auth::Plain`] when the host does not know the device, which is what
    /// the Tauri client does before the first pairing.
    Device,
    /// Mutual TLS with a host outside the trust store. The host may only let
    /// this watch.
    OneOff,
    /// The long pairing code, upgraded to identities when the host supports it.
    Pinned(PairingKey),
}

/// Which codecs the `hello` offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecRequest {
    /// Exactly one codec, no capability mask: the legacy hello the Tauri
    /// viewer sends today.
    Single(Codec),
    /// Offer a set; the host picks AV1, then HEVC, then H.264 by preference.
    Offer(CodecSet),
}

impl CodecRequest {
    /// The `(desired, mask)` the hello carries.
    fn hello_codecs(self) -> (u8, Option<u8>) {
        match self {
            Self::Single(codec) => (codec.wire_id(), None),
            Self::Offer(set) => {
                let (desired, mask) = codec::hello_codecs(set, None);
                (desired, Some(mask))
            }
        }
    }
}

/// Everything a shell decides before a session opens.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectRequest {
    /// Host name or address.
    pub host: String,
    /// Control port (5901 by default on both hosts).
    pub port: u16,
    /// How to authenticate the host.
    pub auth: Auth,
    /// What to ask the host to encode.
    pub codec: CodecRequest,
    /// Requested width in pixels.
    pub width: u16,
    /// Requested height in pixels.
    pub height: u16,
    /// Requested frame rate.
    pub fps: u16,
    /// Requested bitrate ceiling in kbps.
    pub bitrate_kbps: u32,
    /// Encoder quality hint, 0 for the host default, otherwise 50-95.
    pub quality: u8,
    /// Ask the host to switch its display refresh to the request.
    pub match_refresh: bool,
    /// Where to carry video.
    pub media: MediaTransport,
    /// Ask to take over an in-use session (Phase 2 D9 / plan 18).
    pub takeover: bool,
    /// Resume token from a previous connection (Phase 2 D8 / plan 18).
    pub resume_token: Option<[u8; oyna_protocol::RESUME_TOKEN_LEN]>,
    /// Pre-connect on hover to warm the host encoder (Phase 2 D8).
    pub preconnect: bool,
    /// Reverse dial-out path where the host dials out to this viewer/panel (Phase 2 D1).
    pub role_reverse: bool,
    /// Join as a controller-only guest (Phase 3 plan 03, P3): the host injects
    /// this viewer's pads and refuses its pointer, keyboard, clipboard and
    /// files, so a second person can play without driving the desktop.
    pub controller_only: bool,
}

impl ConnectRequest {
    /// A request with the Tauri client's defaults: 1920x1080 at 60 fps and
    /// 20 Mbit/s, H.264 with no capability mask, video over TCP.
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            auth: Auth::Plain,
            codec: CodecRequest::Single(Codec::H264),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            quality: 72,
            match_refresh: false,
            media: MediaTransport::Tcp,
            takeover: false,
            resume_token: None,
            preconnect: false,
            role_reverse: false,
            controller_only: false,
        }
    }

    /// A request suited for a receiver/panel accepting an inbound cast.
    #[must_use]
    pub fn for_cast(width: u16, height: u16, fps: u16) -> Self {
        Self {
            host: String::new(),
            port: 0,
            auth: Auth::Device,
            codec: CodecRequest::Offer(CodecSet::ALL),
            width,
            height,
            fps,
            bitrate_kbps: 20_000,
            quality: 72,
            match_refresh: false,
            media: MediaTransport::Tcp,
            takeover: false,
            resume_token: None,
            preconnect: false,
            role_reverse: true,
            controller_only: false,
        }
    }
}

/// A pre-connected standby session awaiting activation.
pub(crate) struct PreconnectedEntry {
    pub(crate) key: (String, u16),
    pub(crate) session: OpenedSession,
    pub(crate) created_at: std::time::Instant,
}

#[derive(Default)]
pub(crate) struct PreconnectPool {
    entry: std::sync::Mutex<Option<PreconnectedEntry>>,
}

static SHARED_PRECONNECT_POOL: std::sync::LazyLock<Arc<PreconnectPool>> =
    std::sync::LazyLock::new(|| Arc::new(PreconnectPool::default()));

impl std::fmt::Debug for PreconnectPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreconnectPool").finish_non_exhaustive()
    }
}

impl PreconnectPool {
    pub(crate) fn cancel(&self) {
        if let Ok(mut guard) = self.entry.lock()
            && let Some(_entry) = guard.take()
        {
            tracing::debug!("cancelled pre-connected session");
        }
    }
}

/// The viewer's share of a session: an optional device identity, nothing else.
///
/// It holds no state between sessions, so one runtime can run several sessions
/// (one per window) and a shell can keep it for the process lifetime.
#[derive(Debug, Clone, Default)]
pub struct ViewerRuntime {
    device: Option<Arc<DeviceRuntime>>,
    resume: ResumePolicy,
    preconnect_pool: Arc<PreconnectPool>,
}

impl ViewerRuntime {
    /// A viewer without an identity: only [`Auth::Plain`] and
    /// [`Auth::Pinned`] are possible, and pinned codes cannot be upgraded.
    #[must_use]
    pub fn new() -> Self {
        Self {
            device: None,
            resume: ResumePolicy::PLAN_18,
            preconnect_pool: Arc::clone(&SHARED_PRECONNECT_POOL),
        }
    }

    /// A viewer with this device's identity and trust store.
    #[must_use]
    pub fn with_device(device: Arc<DeviceRuntime>) -> Self {
        Self {
            device: Some(device),
            resume: ResumePolicy::PLAN_18,
            preconnect_pool: Arc::clone(&SHARED_PRECONNECT_POOL),
        }
    }

    /// A runtime with an isolated pre-connect pool (e.g. for deterministic testing).
    #[must_use]
    pub fn with_isolated_preconnect_pool(mut self) -> Self {
        self.preconnect_pool = Arc::new(PreconnectPool::default());
        self
    }

    /// The same runtime with another resume policy.
    ///
    /// The default is plan 18's: 250 ms → 2 s, for up to 30 s. A shell that
    /// wants no automatic reconnect can pass a policy whose budget is shorter
    /// than its first delay, so the first wait is already over budget and the
    /// session closes on the drop.
    #[must_use]
    pub const fn with_resume_policy(mut self, resume: ResumePolicy) -> Self {
        self.resume = resume;
        self
    }

    /// How this runtime retries after a drop.
    #[must_use]
    pub const fn resume_policy(&self) -> ResumePolicy {
        self.resume
    }

    /// Open a session, completing the handshake before returning.
    ///
    /// A host that rejects the codec is retried with the next codec both sides
    /// understand, so the returned handle always has a live session. Every
    /// other refusal is an error; nothing is retried here, and the shell
    /// decides whether to try again — which is exactly what a *first* connect
    /// failure is.
    ///
    /// Once the session is open, the handle resumes by itself after a network
    /// blip (plan 18 part A): the request and the sink are kept, and
    /// [`crate::SessionSink::on_resume`] reports progress.
    ///
    /// # Errors
    ///
    /// Any [`ViewerError`]: the socket, the TLS identity, a refusal, or an
    /// acknowledgement that is not OYN1.
    /// Open a session, completing the handshake before returning.
    ///
    /// If an active pre-connected standby session is present in the pool (< 3.0 s old),
    /// it is reused and activated immediately, eliminating cold-start connection latency.
    ///
    /// # Errors
    ///
    /// Any [`ViewerError`]: the socket, the TLS identity, a refusal, or an
    /// acknowledgement that is not OYN1.
    pub async fn connect(
        &self,
        request: &ConnectRequest,
        sink: Arc<dyn SessionSink>,
    ) -> Result<SessionHandle, ViewerError> {
        let key = (request.host.clone(), request.port);
        let mut pre_opened = None;
        if let Ok(mut guard) = self.preconnect_pool.entry.lock()
            && let Some(entry) = guard.as_ref()
            && entry.key == key
            && entry.created_at.elapsed() < Duration::from_millis(3000)
        {
            pre_opened = guard.take().map(|e| e.session);
        }

        let (opened, from_preconnect) = match pre_opened {
            Some(session) => {
                tracing::info!(
                    host = %request.host,
                    port = request.port,
                    "using warmed pre-connected session (Phase 2 D8)"
                );
                (session, true)
            }
            None => (self.open_session(request).await?, false),
        };

        let mut final_req = request.clone();
        if from_preconnect {
            final_req.preconnect = true;
        }

        let handle = session::start(self.clone(), final_req, opened, sink);
        if from_preconnect && !request.preconnect {
            handle.activate();
        }
        Ok(handle)
    }

    /// Pre-connect to a host in standby mode (Phase 2 D8).
    ///
    /// The host initializes capture and its hardware encoder, caches an initial
    /// warm keyframe, and pauses output awaiting activation.
    ///
    /// Pre-connect is disabled if the device is running on battery power to preserve battery life.
    ///
    /// Standby sessions automatically expire and close after 3.0 s if not activated.
    ///
    /// # Errors
    ///
    /// Any [`ViewerError`] encountered during handshake.
    pub async fn pre_connect(&self, request: &ConnectRequest) -> Result<bool, ViewerError> {
        if crate::power::is_on_battery() {
            tracing::debug!("skipping pre-connect: device is running on battery");
            return Ok(false);
        }

        let key = (request.host.clone(), request.port);
        if let Ok(guard) = self.preconnect_pool.entry.lock()
            && let Some(entry) = guard.as_ref()
            && entry.key == key
            && entry.created_at.elapsed() < Duration::from_millis(3000)
        {
            return Ok(true);
        }

        self.cancel_pre_connect();

        let mut pre_req = request.clone();
        pre_req.preconnect = true;
        let opened = self.open_session(&pre_req).await?;

        let pool_clone = Arc::clone(&self.preconnect_pool);
        let key_clone = key.clone();
        if let Ok(mut guard) = self.preconnect_pool.entry.lock() {
            *guard = Some(PreconnectedEntry {
                key,
                session: opened,
                created_at: std::time::Instant::now(),
            });
        }

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(3000)).await;
            if let Ok(mut guard) = pool_clone.entry.lock()
                && let Some(entry) = guard.as_ref()
                && entry.key == key_clone
                && entry.created_at.elapsed() >= Duration::from_millis(3000)
            {
                tracing::debug!("preconnect session expired after 3.0 s; dropping");
                let _ = guard.take();
            }
        });

        Ok(true)
    }

    /// Cancels any active pre-connected standby session.
    pub fn cancel_pre_connect(&self) {
        self.preconnect_pool.cancel();
    }

    /// Accepts an incoming reverse-dial connection from a casting host (Phase 2 D1).
    ///
    /// The laptop dials out to the panel over mutual TLS, authenticates with its device identity,
    /// and then roles reverse: the panel sends `Hello` with `HELLO_FLAG_ROLE_REVERSE`,
    /// and the laptop serves its screen and audio while receiving touch/pen inputs.
    pub(crate) async fn accept_cast_session(
        &self,
        stream: TcpStream,
        request: &ConnectRequest,
    ) -> Result<OpenedSession, ViewerError> {
        let Some(device) = self.device.as_ref() else {
            return Err(ViewerError::NoIdentity {
                action: "accepting an inbound cast session",
            });
        };

        let acceptor = HostAcceptor::new(Arc::clone(device), None, Arc::new(RejectPairingPrompt));

        self.accept_cast_session_with_acceptor(stream, &acceptor, request)
            .await
    }

    /// Accepts an incoming reverse-dial connection using a caller-provided acceptor.
    pub(crate) async fn accept_cast_session_with_acceptor(
        &self,
        stream: TcpStream,
        acceptor: &HostAcceptor,
        request: &ConnectRequest,
    ) -> Result<OpenedSession, ViewerError> {
        let connect_start = std::time::Instant::now();
        let peer_ip = stream.peer_addr().ok().map(|p| p.ip());
        let address = peer_ip.map_or_else(|| "inbound_cast".to_string(), |ip| ip.to_string());

        let connected = accept_cast_transport(acceptor, stream, &address).await?;
        let mut req = request.clone();
        req.role_reverse = true;

        match self
            .open_connected(connected, &req, req.codec, connect_start, &address)
            .await
        {
            Ok(opened) => Ok(opened),
            Err(OpenError::Unsupported) => Err(ViewerError::Rejected {
                reason: Rejection::Unsupported,
            }),
            Err(OpenError::Failed(err)) => Err(err),
        }
    }

    /// Accepts an incoming cast connection and starts the viewer session (Phase 2 D1).
    pub async fn accept_cast(
        &self,
        stream: TcpStream,
        request: &ConnectRequest,
        sink: Arc<dyn SessionSink>,
    ) -> Result<SessionHandle, ViewerError> {
        let mut req = request.clone();
        req.role_reverse = true;
        let opened = self.accept_cast_session(stream, &req).await?;
        let handle = session::start(self.clone(), req, opened, sink);
        Ok(handle)
    }

    /// Accepts an incoming cast connection using a caller-provided acceptor and starts the viewer session.
    pub async fn accept_cast_with_acceptor(
        &self,
        stream: TcpStream,
        acceptor: &HostAcceptor,
        request: &ConnectRequest,
        sink: Arc<dyn SessionSink>,
    ) -> Result<SessionHandle, ViewerError> {
        let mut req = request.clone();
        req.role_reverse = true;
        let opened = self
            .accept_cast_session_with_acceptor(stream, acceptor, &req)
            .await?;
        let handle = session::start(self.clone(), req, opened, sink);
        Ok(handle)
    }

    /// The codec fallback ladder, once. The resumer calls it again on every
    /// attempt, with the caller's original request.
    pub(crate) async fn open_session(
        &self,
        request: &ConnectRequest,
    ) -> Result<OpenedSession, ViewerError> {
        let mut codec = request.codec;
        loop {
            match self.open(request, codec).await {
                Ok(opened) => return Ok(opened),
                Err(OpenError::Unsupported) => {
                    let (desired, mask) = codec.hello_codecs();
                    let offered = mask
                        .unwrap_or_else(|| Codec::from_wire(desired).map_or(0, Codec::mask_bit));
                    let Some((next, remaining)) = codec::fallback_after_reject(offered, desired)
                    else {
                        return Err(ViewerError::Rejected {
                            reason: Rejection::Unsupported,
                        });
                    };
                    tracing::info!(
                        rejected = desired,
                        retry = next,
                        "the host rejected the codec; retrying"
                    );
                    codec = CodecRequest::Offer(CodecSet::from_mask(remaining));
                }
                Err(OpenError::Failed(error)) => return Err(error),
            }
        }
    }

    async fn open(
        &self,
        request: &ConnectRequest,
        codec: CodecRequest,
    ) -> Result<OpenedSession, OpenError> {
        let connect_start = std::time::Instant::now();
        let address = format!("{}:{}", request.host, request.port);
        let connected = self
            .connect_transport(request, &address)
            .await
            .map_err(OpenError::Failed)?;
        self.open_connected(connected, request, codec, connect_start, &address)
            .await
    }

    #[allow(clippy::too_many_lines)]
    async fn open_connected(
        &self,
        connected: Connected,
        request: &ConnectRequest,
        codec: CodecRequest,
        connect_start: std::time::Instant,
        address: &str,
    ) -> Result<OpenedSession, OpenError> {
        let one_off = matches!(request.auth, Auth::OneOff);
        let authenticated = connected.media_token.is_some();
        let peer_ip = connected.peer_ip;

        let wifi_guard = crate::wifi_windows::enable_media_streaming_mode();

        let (udp_socket, udp_port, session_id) = if request.media == MediaTransport::Udp {
            let socket = UdpSocket::bind(("0.0.0.0", 0))
                .await
                .map_err(|source| ViewerError::Connect {
                    address: address.to_string(),
                    source,
                })
                .map_err(OpenError::Failed)?;
            let port = socket
                .local_addr()
                .map_err(|source| ViewerError::Connect {
                    address: address.to_string(),
                    source,
                })
                .map_err(OpenError::Failed)?
                .port();
            (Some(socket), Some(port), new_session_id())
        } else {
            (None, None, 0)
        };

        let (mut read_half, mut write_half) = tokio::io::split(connected.stream);
        let (desired, mask) = codec.hello_codecs();
        let flags = (if authenticated && udp_port.is_some() {
            HELLO_SESSION_KEYS
        } else {
            0
        }) | (if request.match_refresh {
            HELLO_FLAG_MATCH_REFRESH
        } else {
            0
        }) | (if request.takeover {
            oyna_protocol::HELLO_FLAG_TAKEOVER
        } else {
            0
        }) | (if udp_port.is_some() {
            oyna_protocol::HELLO_FLAG_DELAY_GRADIENT
        } else {
            0
        }) | (if request.preconnect {
            HELLO_FLAG_PRECONNECT
        } else {
            0
        }) | (if request.role_reverse {
            HELLO_FLAG_ROLE_REVERSE
        } else {
            0
        }) | (if request.controller_only {
            oyna_protocol::HELLO_FLAG_CONTROLLER_ONLY
        } else {
            0
        });

        if let Some(token) = request.resume_token {
            tracing::debug!(
                %address,
                udp = udp_port.is_some(),
                "sending resume request"
            );
            let packet =
                oyna_protocol::resume_packet(&token, flags, udp_port, udp_port.map(|_| session_id));
            write_half
                .write_all(&packet)
                .await
                .map_err(|source| ViewerError::Connect {
                    address: address.to_string(),
                    source,
                })
                .map_err(OpenError::Failed)?;
        } else {
            let hello = Hello {
                version: 1,
                codec: desired,
                flags,
                width: request.width,
                height: request.height,
                fps: request.fps,
                bitrate_kbps: request.bitrate_kbps,
                // The Tauri client clamps the optional quality byte to 95.
                quality: request.quality.min(95),
                codec_mask: mask,
                udp_port,
                udp_session: udp_port.map(|_| session_id),
            };
            tracing::debug!(
                %address,
                codec = desired,
                mask,
                udp = udp_port.is_some(),
                takeover = request.takeover,
                role_reverse = request.role_reverse,
                "sending hello"
            );
            write_half
                .write_all(&hello.packet())
                .await
                .map_err(|source| ViewerError::Connect {
                    address: address.to_string(),
                    source,
                })
                .map_err(OpenError::Failed)?;
        }

        let budget = if one_off {
            ONE_OFF_HANDSHAKE_TIMEOUT
        } else {
            HANDSHAKE_TIMEOUT
        };
        let (header, payload) = tokio::time::timeout(budget, read_hello_ack(&mut read_half))
            .await
            .map_err(|_| {
                OpenError::Failed(ViewerError::Handshake {
                    address: address.to_owned(),
                    detail: "the host did not answer the handshake".to_owned(),
                })
            })?
            .map_err(|error| {
                OpenError::Failed(ViewerError::Handshake {
                    address: address.to_owned(),
                    detail: error.to_string(),
                })
            })?;
        debug_assert_eq!(header.raw_type, TYPE_ACK);
        // The host answers `unsupported` before the acknowledgement is worth
        // parsing, so the ladder can try the next codec.
        if payload.first() == Some(&ACK_STATUS_UNSUPPORTED) {
            return Err(OpenError::Unsupported);
        }
        let ack = HelloAck::decode(&payload).map_err(|error| {
            OpenError::Failed(ViewerError::Handshake {
                address: address.to_owned(),
                detail: error.to_string(),
            })
        })?;
        if ack.status != 0 {
            if ack.status == oyna_protocol::ACK_STATUS_IN_USE {
                let holder = ack
                    .holder_name
                    .unwrap_or_else(|| "another device".to_owned());
                return Err(OpenError::Failed(ViewerError::Rejected {
                    reason: Rejection::InUse { holder },
                }));
            }
            return Err(OpenError::Failed(ViewerError::Rejected {
                reason: Rejection::from_status(ack.status),
            }));
        }

        let codec = Codec::from_wire(ack.codec).ok_or_else(|| {
            OpenError::Failed(ViewerError::Handshake {
                address: address.to_owned(),
                detail: format!("the host chose an unknown codec {}", ack.codec),
            })
        })?;
        let input_space = match ack.input_space {
            0 => InputSpace::VideoPixels,
            1 => InputSpace::DesktopPoints,
            other => {
                return Err(OpenError::Failed(ViewerError::Handshake {
                    address: address.to_owned(),
                    detail: format!("the host sent an unknown input space {other}"),
                }));
            }
        };
        let media = if ack.transport == 1 && udp_socket.is_some() {
            MediaTransport::Udp
        } else {
            MediaTransport::Tcp
        };
        let connect_duration_ms =
            u32::try_from(connect_start.elapsed().as_millis()).unwrap_or(u32::MAX);
        let info = StreamInfo {
            width: ack.width,
            height: ack.height,
            fps: ack.fps,
            codec,
            encrypted: connected.encrypted,
            media,
            display_id: ack.display_id,
            point_width: point_extent(ack.point_width, ack.width),
            point_height: point_extent(ack.point_height, ack.height),
            input_space,
            udp_source_port: ack.udp_source_port,
            uplink_nack: ack.uplink_flags & UPLINK_NACK != 0,
            tls_resumed: connected.tls_resumed,
            connect_duration_ms,
        };
        tracing::info!(
            %address,
            width = info.width,
            height = info.height,
            fps = info.fps,
            codec = codec.name(),
            transport = info.transport_name(),
            "session opened"
        );

        let udp = match (media, udp_socket) {
            (MediaTransport::Udp, Some(socket)) => {
                punch(&socket, peer_ip, ack.udp_source_port).await;
                let session_nonce = connected.media_nonce.or(ack.session_nonce);
                let receiver = new_receiver(session_id, connected.media_token, session_nonce)
                    .map_err(|error| {
                        OpenError::Failed(ViewerError::Handshake {
                            address: address.to_owned(),
                            detail: format!("media keys: {error}"),
                        })
                    })?;
                let uplink_target = match (connected.media_token.is_some(), peer_ip) {
                    (true, Some(ip)) if info.uplink_nack && ack.udp_source_port != 0 => {
                        Some(std::net::SocketAddr::new(ip, ack.udp_source_port))
                    }
                    _ => None,
                };
                if let Some(target) = uplink_target {
                    tracing::info!(%target, "OYN2 NACKs use the authenticated UDP uplink");
                }
                // Plan 10 and Phase 3 plan 03: the host seals InputAck and
                // Rumble with the same session key.
                let control_opener = crate::input_udp::ControlOpener::new(
                    session_id,
                    connected.media_token.as_ref(),
                    session_nonce.as_ref(),
                );
                let qos_guard = match (peer_ip, ack.udp_source_port) {
                    (Some(ip), port) if port != 0 => {
                        let dest = std::net::SocketAddr::new(ip, port);
                        crate::qos_windows::apply_qwave_marking(
                            &socket,
                            dest,
                            crate::qos_windows::QosTrafficType::AudioVideo,
                        )
                    }
                    _ => None,
                };
                Some(UdpSession {
                    socket,
                    receiver,
                    uplink_target,
                    control_opener,
                    _qos_guard: qos_guard,
                    // At 120 fps and above the whole NACK window has to fit
                    // inside one frame (Phase 3 plan 02 M2).
                    frame_interval: (ack.fps > 0)
                        .then(|| Duration::from_micros(1_000_000 / u64::from(ack.fps))),
                })
            }
            _ => None,
        };

        Ok(OpenedSession {
            info,
            read_half,
            write_half,
            udp,
            device: self.device.clone(),
            host_key: connected.host_key,
            wifi_guard,
        })
    }

    async fn connect_transport(
        &self,
        request: &ConnectRequest,
        address: &str,
    ) -> Result<Connected, ViewerError> {
        match &request.auth {
            Auth::Plain => connect_plain(address).await,
            Auth::Pinned(key) => connect_pinned(address, key, self.device.as_ref()).await,
            Auth::Device => {
                let Some(runtime) = self.device.as_ref() else {
                    return Err(ViewerError::NoIdentity {
                        action: "a trusted-device session",
                    });
                };
                match connect_device(address, runtime).await {
                    Ok(connected) => Ok(connected),
                    Err(device_error) => {
                        tracing::debug!(
                            error = %device_error,
                            "no device session; trying the plain protocol"
                        );
                        match connect_plain(address).await {
                            Ok(connected) => Ok(connected),
                            // A host that is asleep or unreachable fails both
                            // paths with a transport error. Reporting
                            // "authentication failed" would hide that, and
                            // wake-then-connect would treat it as permanent.
                            Err(plain_error)
                                if matches!(
                                    device_error,
                                    ViewerError::Connect { .. } | ViewerError::Timeout { .. }
                                ) =>
                            {
                                tracing::debug!(
                                    %plain_error,
                                    "the plain fallback failed too; reporting the transport error"
                                );
                                Err(device_error)
                            }
                            Err(plain_error) => Err(ViewerError::Authentication {
                                address: address.to_owned(),
                                detail: format!(
                                    "device session: {device_error}; plain: {plain_error}"
                                ),
                            }),
                        }
                    }
                }
            }
            Auth::OneOff => {
                let Some(runtime) = self.device.as_ref() else {
                    return Err(ViewerError::NoIdentity {
                        action: "one-off access",
                    });
                };
                let stream = connect_tcp(address).await?;
                let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
                let (tls, secrets) = connect_once(stream, runtime).await.map_err(|error| {
                    ViewerError::Authentication {
                        address: address.to_owned(),
                        detail: error.to_string(),
                    }
                })?;
                Ok(Connected {
                    stream: Box::new(tls),
                    peer_ip,
                    // A one-off host is not in the trust store, so its
                    // capabilities are never stored against a device record.
                    host_key: None,
                    media_token: Some(secrets.media_secret),
                    media_nonce: Some(secrets.media_nonce),
                    encrypted: true,
                    tls_resumed: false,
                })
            }
        }
    }
}

struct RejectPairingPrompt;

impl PairingPrompt for RejectPairingPrompt {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Reject })
    }
}

async fn accept_cast_transport(
    acceptor: &HostAcceptor,
    stream: TcpStream,
    address: &str,
) -> Result<Connected, ViewerError> {
    let accepted = acceptor
        .accept(stream)
        .await
        .map_err(|error| ViewerError::Authentication {
            address: address.to_string(),
            detail: error.to_string(),
        })?;

    match accepted {
        Accepted::Session(session) => {
            let permissions = session.peer.permissions;
            if !permissions.contains(oyna_core::Permissions::CAST)
                && !permissions.contains(oyna_core::Permissions::VIEW)
            {
                return Err(ViewerError::Authentication {
                    address: address.to_string(),
                    detail: format!("peer {} is not authorized for casting", session.peer.name),
                });
            }
            let peer_ip = session.stream.get_ref().0.peer_addr().ok().map(|p| p.ip());
            Ok(Connected {
                stream: Box::new(session.stream),
                peer_ip,
                host_key: Some(session.peer.public_key),
                media_token: Some(session.media_secret),
                media_nonce: Some(session.media_nonce),
                encrypted: true,
                tls_resumed: session.resumed,
            })
        }
        Accepted::OneOff(one_off) => {
            let peer_ip = one_off.stream.get_ref().0.peer_addr().ok().map(|p| p.ip());
            Ok(Connected {
                stream: Box::new(one_off.stream),
                peer_ip,
                host_key: None,
                media_token: Some(one_off.media_secret),
                media_nonce: Some(one_off.media_nonce),
                encrypted: true,
                tls_resumed: false,
            })
        }
        Accepted::Paired(_) | Accepted::Legacy(_) => Err(ViewerError::Authentication {
            address: address.to_string(),
            detail: "unexpected connection type during cast accept".to_string(),
        }),
    }
}

/// A connected control stream plus what authentication derived.
struct Connected {
    stream: BoxedStream,
    /// Peer address before TLS, for the OYN2 punch.
    peer_ip: Option<IpAddr>,
    /// The host's device key, when this is a mutually authenticated device
    /// session. It is what a `wake` capability is stored against.
    host_key: Option<[u8; 32]>,
    /// Takes the pairing token's place in the media key derivation.
    media_token: Option<[u8; 32]>,
    /// The exporter nonce for a device session.
    media_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Whether the control stream is TLS.
    encrypted: bool,
    /// Whether this session resumed via a TLS 1.3 session ticket.
    tls_resumed: bool,
}

enum OpenError {
    /// The host answered `unsupported`; another codec may work.
    Unsupported,
    Failed(ViewerError),
}

async fn connect_tcp(address: &str) -> Result<TcpStream, ViewerError> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address))
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|source| ViewerError::Connect {
            address: address.to_owned(),
            source,
        })?;
    stream
        .set_nodelay(true)
        .map_err(|source| ViewerError::Connect {
            address: address.to_owned(),
            source,
        })?;
    Ok(stream)
}

async fn connect_plain(address: &str) -> Result<Connected, ViewerError> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    Ok(Connected {
        stream: Box::new(stream),
        peer_ip,
        host_key: None,
        media_token: None,
        media_nonce: None,
        encrypted: false,
        tls_resumed: false,
    })
}

async fn connect_device(
    address: &str,
    runtime: &Arc<DeviceRuntime>,
) -> Result<Connected, ViewerError> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    let (tls, secrets) =
        connect_session(stream, runtime)
            .await
            .map_err(|error| ViewerError::Authentication {
                address: address.to_owned(),
                detail: error.to_string(),
            })?;
    Ok(Connected {
        stream: Box::new(tls),
        peer_ip,
        host_key: Some(secrets.host_key),
        media_token: Some(secrets.media_secret),
        media_nonce: Some(secrets.media_nonce),
        encrypted: true,
        tls_resumed: secrets.resumed,
    })
}

/// The long pairing code. With an identity, the exchange also upgrades the host
/// to a device, which is what the Tauri client does.
async fn connect_pinned(
    address: &str,
    key: &PairingKey,
    device: Option<&Arc<DeviceRuntime>>,
) -> Result<Connected, ViewerError> {
    if let Some(runtime) = device {
        // The upgrade path may need two connections (it probes `OPA2` before
        // falling back to the plain code), so it gets the handshake budget
        // rather than the single-handshake one.
        let (tls, upgraded) = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            connect_legacy(|| TcpStream::connect(address.to_owned()), key, runtime),
        )
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|error| ViewerError::Authentication {
            address: address.to_owned(),
            detail: error.to_string(),
        })?;
        if let Some(peer) = upgraded {
            tracing::info!(device = %peer.name, "long code upgraded to a device identity");
        } else {
            tracing::info!("paired with the long code; the host cannot upgrade yet");
        }
        let peer_ip = tls.get_ref().0.peer_addr().ok().map(|peer| peer.ip());
        return Ok(Connected {
            stream: Box::new(tls),
            peer_ip,
            host_key: None,
            media_token: Some(*key.token()),
            media_nonce: None,
            encrypted: true,
            tls_resumed: false,
        });
    }

    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    let tls = tokio::time::timeout(PINNED_TIMEOUT, open_paired(stream, key))
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|error| ViewerError::Authentication {
            address: address.to_owned(),
            detail: error.to_string(),
        })?;
    Ok(Connected {
        stream: Box::new(tls),
        peer_ip,
        host_key: None,
        media_token: Some(*key.token()),
        media_nonce: None,
        encrypted: true,
        tls_resumed: false,
    })
}

/// A port and session id the host's OYN2 sender will talk to.
fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

/// Opens the client's media socket's return path through NATs and APs that drop
/// unsolicited datagrams. A host on the LAN needs no punch, and a failed one
/// must not stop the session: OYN2 will report its own trouble.
async fn punch(socket: &UdpSocket, peer_ip: Option<IpAddr>, source_port: u16) {
    let (Some(ip), true) = (peer_ip, source_port != 0) else {
        return;
    };
    let target = std::net::SocketAddr::new(ip, source_port);
    for _ in 0..3 {
        if let Err(error) = socket.send_to(&[0u8], target).await {
            tracing::warn!(%error, %target, "UDP punch failed");
            return;
        }
    }
    tracing::info!(%target, "UDP punch sent from the media socket");
}

fn new_receiver(
    session_id: u32,
    token: Option<[u8; 32]>,
    nonce: Option<[u8; SESSION_NONCE_LEN]>,
) -> Result<Receiver, oyna_transport::CryptoError> {
    match (token, nonce) {
        (Some(token), Some(nonce)) => Receiver::with_session_keys(session_id, &token, &nonce),
        (Some(token), None) => Receiver::with_token(session_id, &token),
        (None, _) => Ok(Receiver::new(session_id)),
    }
}

/// `helloAck` carries the desktop size as `f32`; a legacy or zero value falls
/// back to the video size, as `StreamDescription` does.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn point_extent(reported: f32, fallback: u16) -> f32 {
    if reported.is_finite() && reported > 0.5 && reported < f32::from(u16::MAX) {
        reported.round()
    } else {
        f32::from(fallback)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_single_codec_hello_matches_the_tauri_fifteen_byte_payload() {
        let request = ConnectRequest::new("host", 5901);
        let (desired, mask) = request.codec.hello_codecs();
        let hello = Hello {
            version: 1,
            codec: desired,
            flags: 0,
            width: request.width,
            height: request.height,
            fps: request.fps,
            bitrate_kbps: request.bitrate_kbps,
            quality: request.quality,
            codec_mask: mask,
            udp_port: None,
            udp_session: None,
        };
        let payload = hello.encode_payload();
        // version 1, H.264, no flags, 1920x1080, 60 fps, 20000 kbps, quality 72.
        assert_eq!(
            payload,
            vec![
                0, 1, 1, 0, 0x07, 0x80, 0x04, 0x38, 0, 60, 0, 0, 0x4e, 0x20, 72
            ]
        );
        assert_eq!(hello.packet()[4], oyna_protocol::TYPE_HELLO);
    }

    #[test]
    fn an_offered_set_asks_for_av1_first_and_carries_the_mask() {
        let (desired, mask) = CodecRequest::Offer(CodecSet::ALL).hello_codecs();
        assert_eq!(desired, Codec::Av1.wire_id());
        assert_eq!(mask, Some(0b111));
    }

    #[test]
    fn a_zero_point_size_falls_back_to_the_video_size() {
        assert_eq!(point_extent(0.0, 1280), 1280.0);
        assert_eq!(point_extent(f32::NAN, 720), 720.0);
        assert_eq!(point_extent(2560.4, 1280), 2560.0);
    }
}
