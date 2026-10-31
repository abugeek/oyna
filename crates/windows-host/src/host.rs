//! OrchardStream Windows host. Each viewer gets its own capture and NVENC
//! session, up to `--max-viewers`.
//!
//! WGC captures the primary monitor as BGRA8, NVENC encodes H.264 Annex-B,
//! and the shared OPV2 Rust sender transports FEC-protected UDP datagrams. The
//! same TCP connection carries input, control, NACKs, receiver reports, ping,
//! and timing samples.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use orchardpane_bonjour_discovery::HostAdvertiser;
use orchardpane_core::{Permissions, Platform};
use orchardpane_device::{Accepted, ApprovalHub, DeviceRuntime, HostAcceptor};
use orchardpane_input_injector::{GuestPermission, InputInjector};
use orchardpane_pairing::{accept_paired, HostIdentity, AUTH_TIMEOUT};
use orchardpane_transport::codec::{self, ClientRequest, CodecSet};
use orchardpane_transport::{
    NackRequest, ReceiverReport, SenderConfig, ThreadedSender, MAX_DATAGRAM_SIZE, UPLINK_NACK,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::audio::{AudioCapture, AudioOutput};
use crate::av1;
use crate::capture::{
    host_monotonic_us, probe_hardware_encoders, CaptureFlags, FrameSink, WindowsCapture,
    WindowsCaptureControl,
};
use crate::consent;
use crate::protocol::AudioMode;
use crate::protocol::{
    self, ControlEvent, FeedbackEvent, GamepadEvent, Hello, KeyEvent, MouseEvent, NackEvent,
    ACK_STATUS_BUSY, CONTROL_AUDIO, CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES,
    CONTROL_REQUEST_KEYFRAME, CONTROL_SET_BITRATE, CONTROL_SET_FPS, TYPE_APPROVAL,
    TYPE_APPROVAL_REQUEST, TYPE_CLIPBOARD, TYPE_CONTROL, TYPE_FEEDBACK, TYPE_GAMEPAD, TYPE_HELLO,
    TYPE_KEY, TYPE_MOUSE, TYPE_NACK, TYPE_PING, TYPE_TRUST,
};

/// A trusted-device session and the store to sync signed records with.
struct TrustSync {
    runtime: Arc<DeviceRuntime>,
    peer_key: [u8; 32],
    approvals: Option<Arc<ApprovalHub>>,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
pub struct HostArgs {
    pub bind: String,
    pub port: u16,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: usize,
    pub log_input: bool,
    pub pairing_key_file: Option<String>,
    /// Device identity and trust: viewers that paired by comparing codes, and
    /// old long-code viewers that upgrade. Built with [`crate::device::build_acceptor`].
    pub device: Option<Arc<HostAcceptor>>,
    /// Offer Opus audio when the encoder is available (`--no-opus` clears it).
    pub opus: bool,
    /// Target audio bitrate in kbps (default 192).
    pub audio_bitrate_kbps: u32,
    /// Number of previous audio frames copied into each datagram (0-3, default 0).
    pub audio_redundancy: u8,
    /// Use P6 + high-quality tuning and VBR instead of latency-first P3 + CBR.
    pub encode_quality: bool,
    /// Concurrent viewers. Each one runs its own capture and NVENC session, so
    /// this is bounded by GPU encoder sessions as well as bandwidth.
    pub max_viewers: usize,
    /// Ask the person at this PC before each viewer is served.
    pub require_consent: bool,
    /// Every viewer is watch-only, whatever the consent prompt says.
    pub view_only: bool,
    /// No screen at this host: one-off requests go to the owner's other
    /// devices for a signed approval (`--headless`).
    pub headless: bool,
    /// Live approval delivery for a headless host.
    pub approvals: Option<Arc<ApprovalHub>>,
}

impl Default for HostArgs {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".to_string(),
            port: 5901,
            fps: 120,
            bitrate_kbps: 80_000,
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            device: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: false,
            headless: false,
            approvals: None,
        }
    }
}

static HOST_CODECS: OnceLock<CodecSet> = OnceLock::new();

/// Codecs this GPU can hardware-encode, probed once through NVENC.
fn host_codecs() -> CodecSet {
    *HOST_CODECS.get_or_init(probe_hardware_encoders)
}

pub async fn run(args: HostArgs) -> Result<(), String> {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    run_with_shutdown(args, rx).await
}

pub async fn run_with_shutdown(
    args: HostArgs,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    tracing::info!(
        fps = args.fps,
        bitrate_kbps = args.bitrate_kbps,
        monitor = args.monitor,
        log_input = args.log_input,
        pairing = args.pairing_key_file.is_some(),
        max_viewers = args.max_viewers,
        require_consent = args.require_consent,
        view_only = args.view_only,
        "host arguments"
    );
    let listener = TcpListener::bind((args.bind.as_str(), args.port))
        .await
        .map_err(|error| format!("bind {}:{}: {error}", args.bind, args.port))?;

    let pairing = if let Some(path) = args.pairing_key_file.as_deref() {
        let identity = HostIdentity::load_or_create(Path::new(path))
            .map_err(|error| format!("pairing identity {path}: {error}"))?;
        tracing::info!(
            key_file = path,
            fingerprint = %hex_fingerprint(identity.fingerprint()),
            "pinned TLS 1.3 pairing enabled"
        );
        if let Ok(code) = std::fs::read_to_string(path) {
            tracing::info!(pairing_code = %code.trim(), "pairing code for clients");
        }
        Some(Arc::new(identity))
    } else {
        None
    };

    tracing::info!(addr = %listener.local_addr().map(|addr| addr.to_string()).unwrap_or_default(), "OrchardStream Windows NVENC host listening");
    if pairing.is_some() {
        tracing::info!(
            "pinned TLS mode: clients must paste the pairing code; OPV2 UDP is AES-GCM authenticated"
        );
    } else {
        tracing::info!(
            "legacy compatibility mode: select OPV2 UDP in the viewer for the lowest latency path"
        );
    }

    // Probe before advertising so the mDNS record reflects the real encoders.
    let advertised_codecs = host_codecs().txt_list();

    let instance_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    let host_uuid = format!("windows-{}", instance_name.to_ascii_lowercase());
    let _advertiser = match HostAdvertiser::register_orchard(
        &instance_name,
        args.port,
        &host_uuid,
        "windows",
        &advertised_codecs,
        args.fps,
        pairing.is_some() || args.device.is_some(),
    ) {
        Ok(advertiser) => {
            tracing::info!(%instance_name, port = args.port, "advertising _orchardpane._tcp over mDNS");
            Some(advertiser)
        }
        Err(error) => {
            tracing::warn!(%error, "mDNS advertising failed; connect by IP instead");
            None
        }
    };

    let active_viewers = Arc::new(AtomicUsize::new(0));
    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                let (stream, peer) = accept_res.map_err(|error| format!("accept: {error}"))?;
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(?error, "stream.set_nodelay failed");
                }
                tracing::info!(%peer, "client connected");
                let connection_args = args.clone();
                let connection_pairing = pairing.clone();
                let connection_active = Arc::clone(&active_viewers);
                tokio::spawn(async move {
                    let result = handle_connection(
                        stream,
                        peer,
                        connection_args,
                        connection_pairing,
                        connection_active,
                    )
                    .await;
                    if let Err(error) = result {
                        tracing::warn!(%peer, %error, "client session ended with error");
                    }
                    tracing::info!(%peer, "client disconnected");
                });
            }
            change = shutdown_rx.changed() => {
                if change.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("Host shutdown signal received; stopping listener");
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Owns one viewer slot and releases it on every exit path.
struct ViewerSlot(Arc<AtomicUsize>);

impl ViewerSlot {
    /// Takes a slot unless `max` viewers are already being served.
    fn acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < max).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(active)))
    }
}

impl Drop for ViewerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What the viewer may do once served.
#[derive(Debug, Clone, Copy)]
struct ViewerAccess {
    view_only: bool,
    /// Input is ignored until this instant; one-off sessions get ten seconds.
    control_after: Instant,
}

/// Applies `--view-only` and the optional consent prompt. `None` refuses.
async fn authorize_viewer(peer: SocketAddr, args: &HostArgs) -> Option<ViewerAccess> {
    let mut access = ViewerAccess {
        view_only: args.view_only,
        control_after: Instant::now(),
    };
    if args.require_consent {
        let decision = tokio::task::spawn_blocking(move || consent::ask(peer))
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "consent prompt task failed; refusing viewer");
                consent::Decision::Deny
            });
        match decision {
            consent::Decision::Deny => {
                tracing::warn!(%peer, "host user refused the viewer");
                return None;
            }
            consent::Decision::ViewOnly => access.view_only = true,
            consent::Decision::Control => {}
        }
    }
    Some(access)
}

async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    args: HostArgs,
    pairing: Option<Arc<HostIdentity>>,
    active_viewers: Arc<AtomicUsize>,
) -> Result<(), String> {
    // Reserve a slot before the TLS/hello exchange so clients beyond the cap
    // cannot race the others into the capture/encoder setup.
    let slot = ViewerSlot::acquire(&active_viewers, args.max_viewers.max(1));

    if let Some(device) = args.device.clone() {
        return match device.accept(stream).await {
            Ok(Accepted::Session(session)) => {
                let permissions = session.peer.permissions;
                if !permissions.contains(Permissions::VIEW) {
                    tracing::warn!(%peer, device = %session.peer.name, "trusted device may not view this screen");
                    return Err("the device lacks the view permission".to_string());
                }
                tracing::info!(%peer, device = %session.peer.name, "trusted device authenticated");
                let view_only = !permissions.contains(Permissions::CONTROL);
                let trust = TrustSync {
                    runtime: Arc::clone(device.runtime()),
                    peer_key: session.peer.public_key,
                    approvals: args.approvals.clone(),
                };
                admit_and_serve(
                    session.stream,
                    peer,
                    &args,
                    slot.is_some(),
                    Some(&session.media_secret),
                    Some(&session.media_nonce),
                    view_only,
                    None,
                    Some(&trust),
                )
                .await
            }
            Ok(Accepted::Legacy(legacy)) => {
                match &legacy.upgraded {
                    Some(device) => {
                        tracing::info!(%peer, device = %device.name, "pairing code client upgraded to a device identity");
                    }
                    None => {
                        tracing::info!(%peer, "paired client authenticated with the pairing code");
                    }
                }
                admit_and_serve(
                    legacy.stream,
                    peer,
                    &args,
                    slot.is_some(),
                    Some(&legacy.token),
                    None,
                    false,
                    None,
                    None,
                )
                .await
            }
            Ok(Accepted::Paired(device)) => {
                tracing::info!(%peer, device = %device.name, "device paired");
                Ok(())
            }
            Ok(Accepted::OneOff(one)) => {
                tracing::info!(%peer, "one-off access request from an unknown device");
                let mut allow_control = false;
                let allowed = if args.headless {
                    let Some(hub) = args.approvals.clone() else {
                        return Err(
                            "a headless host needs a device store to request approval".to_string()
                        );
                    };
                    let request =
                        hub.request(one.peer_key, "An unpaired device", Platform::Unknown)?;
                    tracing::info!(
                        %peer,
                        "waiting up to two minutes for a trusted device to approve"
                    );
                    hub.wait(&request).await
                } else {
                    match consent::ask(peer) {
                        consent::Decision::Deny => false,
                        consent::Decision::ViewOnly => true,
                        consent::Decision::Control => {
                            allow_control = true;
                            true
                        }
                    }
                };
                if !allowed {
                    return Err("the host person refused one-off access".to_string());
                }
                if args.headless {
                    // A headless approval is signed with the permissions the
                    // approving device chose; serve the same control the macOS
                    // host grants instead of always forcing view-only.
                    if let Some(device) = args.device.as_ref() {
                        if let Ok(trust) = device.runtime().trust().lock() {
                            allow_control = trust.allows(&one.peer_key, Permissions::CONTROL);
                        }
                    }
                }
                if !args.headless && consent::ask_remember(peer) {
                    let name = format!("Guest at {}", peer.ip());
                    if let Some(device) = args.device.as_ref() {
                        match device.runtime().remember_one_off(
                            one.peer_key,
                            &name,
                            Platform::Unknown,
                        ) {
                            Ok(event) => {
                                tracing::info!(?event, "remembered a one-off visitor");
                            }
                            Err(error) => {
                                tracing::warn!(%error, "could not remember the one-off visitor");
                            }
                        }
                    } else {
                        tracing::warn!("no device store to remember this visitor");
                    }
                }
                tokio::time::timeout(
                    Duration::from_secs(3_600),
                    admit_and_serve(
                        one.stream,
                        peer,
                        &args,
                        slot.is_some(),
                        Some(&one.media_secret),
                        Some(&one.media_nonce),
                        !allow_control,
                        allow_control.then_some(Duration::from_secs(10)),
                        None,
                    ),
                )
                .await
                .map_err(|_| "the one-off session reached its one-hour limit".to_string())?
            }
            Err(error) => Err(format!("device handshake: {error}")),
        };
    }

    if let Some(identity) = pairing {
        let acceptor = identity
            .acceptor()
            .map_err(|error| format!("TLS acceptor: {error}"))?;
        let stream = match tokio::time::timeout(
            AUTH_TIMEOUT,
            accept_paired(&acceptor, stream, identity.pairing_key()),
        )
        .await
        {
            Ok(Ok(stream)) => {
                tracing::info!(%peer, "paired client authenticated");
                stream
            }
            Ok(Err(error)) => return Err(format!("paired handshake: {error}")),
            Err(_) => return Err("paired handshake timed out".to_string()),
        };
        admit_and_serve(
            stream,
            peer,
            &args,
            slot.is_some(),
            Some(identity.pairing_key().token()),
            None,
            false,
            None,
            None,
        )
        .await
    } else {
        admit_and_serve(
            stream,
            peer,
            &args,
            slot.is_some(),
            None,
            None,
            false,
            None,
            None,
        )
        .await
    }
}

/// Rejects the viewer when over the limit or refused by the host user,
/// otherwise serves it. The caller keeps the viewer slot until this returns.
#[allow(clippy::too_many_arguments)]
async fn admit_and_serve<S>(
    stream: S,
    peer: SocketAddr,
    args: &HostArgs,
    has_slot: bool,
    media_token: Option<&[u8; 32]>,
    media_nonce: Option<&[u8; orchardpane_transport::SESSION_NONCE_LEN]>,
    force_view_only: bool,
    control_delay: Option<Duration>,
    trust: Option<&TrustSync>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !has_slot {
        return reject_busy(stream, peer).await;
    }
    let Some(mut access) = authorize_viewer(peer, args).await else {
        return reject_with(stream, peer, ACK_STATUS_BUSY).await;
    };
    access.view_only |= force_view_only;
    if let Some(delay) = control_delay {
        access.control_after = Instant::now() + delay;
    }
    serve_client(stream, peer, args, access, media_token, media_nonce, trust).await
}

/// Reads the new client's hello and answers with the protocol's busy status
/// instead of leaving the TCP connection queued behind the active session.
async fn reject_busy<S>(stream: S, peer: SocketAddr) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tracing::warn!(%peer, "host is at its viewer limit; rejecting client");
    reject_with(stream, peer, ACK_STATUS_BUSY).await
}

/// Answers the hello with `status`. A viewer the host user declined also gets
/// the busy status: no dedicated refusal code exists that old clients parse.
async fn reject_with<S>(mut stream: S, peer: SocketAddr, status: u8) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (kind, payload) =
        tokio::time::timeout(Duration::from_secs(5), protocol::read_packet(&mut stream))
            .await
            .map_err(|_| "busy handshake timed out".to_string())?
            .map_err(|error| format!("read hello: {error}"))?;
    if kind != TYPE_HELLO {
        return Err(format!("expected hello, got packet type {kind}"));
    }
    let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
    tracing::debug!(%peer, codec = hello.codec, status, "rejecting client");
    let ack = protocol::hello_ack(status, hello.codec, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0);
    stream
        .write_all(&ack)
        .await
        .map_err(|error| format!("write busy ack: {error}"))?;
    stream
        .flush()
        .await
        .map_err(|error| format!("flush busy ack: {error}"))
}

fn hex_fingerprint(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

type ParameterSetCache = HashMap<(u8, u8), Vec<u8>>;

struct MediaSink {
    sender: Option<Arc<ThreadedSender>>,
    write_tx: mpsc::Sender<Vec<u8>>,
    last_timing_us: AtomicU64,
    /// Armed only after the hello ACK is queued. Capture can start before the
    /// TCP writer flushes, so a timing packet must be blocked here rather than
    /// relying on the channel race.
    ready: AtomicBool,
    codec: u8,
    /// Shared with [`CaptureFlags`]. A sender-side frame drop leaves a hole in
    /// the reference chain; ask NVENC for an IDR on the next frame so every
    /// codec recovers, even when AV1 hides the damage from the decoder.
    force_keyframe: Arc<AtomicBool>,
    last_dropped_frames: AtomicU64,
    /// Per session: concurrent viewers can run at different sizes, so their
    /// SPS/PPS/VPS and sequence headers must never be shared.
    parameter_sets: Mutex<ParameterSetCache>,
}

impl MediaSink {
    fn note_sender_drops(&self) {
        let Some(sender) = &self.sender else {
            return;
        };
        let dropped = sender.stats().dropped_frames;
        let previous = self.last_dropped_frames.swap(dropped, Ordering::Relaxed);
        if dropped > previous {
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
    }
}

impl FrameSink for MediaSink {
    fn deliver(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
    ) {
        let augmented = ensure_parameter_sets(&self.parameter_sets, data, keyframe, self.codec);
        let data = augmented.as_deref().unwrap_or(data);
        let pts_u32 = u32::try_from(pts_us).unwrap_or(0);
        if let Some(sender) = &self.sender {
            self.note_sender_drops();
            if let Err(error) = sender.send_frame(data, pts_u32, keyframe) {
                tracing::debug!(?error, "OPV2 sender queue rejected a frame");
            }
            self.note_sender_drops();
        } else if let Err(error) = self
            .write_tx
            .try_send(protocol::video_packet(pts_us, keyframe, data))
        {
            tracing::debug!(?error, "TCP video queue rejected a frame");
        }

        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let last = self.last_timing_us.load(Ordering::Relaxed);
        if (last == 0 || send_host_us.saturating_sub(last) >= 500_000)
            && self
                .last_timing_us
                .compare_exchange(last, send_host_us, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let encode_us =
                u32::try_from(send_host_us.saturating_sub(capture_host_us)).unwrap_or(u32::MAX);
            if let Err(error) = self.write_tx.try_send(protocol::timing_packet(
                pts_u32,
                capture_host_us,
                send_host_us,
                encode_us,
            )) {
                tracing::debug!(?error, "write_tx.try_send failed");
            }
        }
    }
}

async fn serve_client<S>(
    stream: S,
    peer: SocketAddr,
    args: &HostArgs,
    access: ViewerAccess,
    media_token: Option<&[u8; 32]>,
    media_nonce: Option<&[u8; orchardpane_transport::SESSION_NONCE_LEN]>,
    trust: Option<&TrustSync>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let local_client = peer.ip().is_loopback()
        || orchardpane_bonjour_discovery::get_local_ip_set().contains(&peer.ip());
    if local_client {
        tracing::warn!(
            %peer,
            "local loopback client: relative mouse injection is disabled to prevent cursor feedback"
        );
    }
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let (packet_tx, mut packet_rx) = mpsc::channel::<Vec<u8>>(64);
    // Audio has its own queue and the writer polls it first. A video or
    // control burst must not sit in front of a 20 ms audio buffer on TCP.
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                Some(packet) = audio_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                Some(packet) = packet_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let (kind, payload) = protocol::read_packet(&mut read_half)
        .await
        .map_err(|error| format!("read hello: {error}"))?;
    if kind != TYPE_HELLO {
        return Err(format!("expected hello, got packet type {kind}"));
    }
    let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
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
        "client hello"
    );
    if hello.version != 1 {
        send_ack(&packet_tx, 3, 1, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0).await;
        return Err(format!("unsupported protocol version {}", hello.version));
    }
    let chosen = codec::select(
        ClientRequest {
            desired_wire: hello.codec,
            mask: hello.codec_mask,
        },
        host_codecs(),
    );
    let Some(chosen) = chosen else {
        send_ack(&packet_tx, 2, 1, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0).await;
        return Err(format!(
            "no common codec: client asked for {} (mask {:?}), host encodes {}",
            hello.codec,
            hello.codec_mask,
            host_codecs().txt_list()
        ));
    };
    let codec = chosen.wire_id();
    tracing::info!(%peer, codec = chosen.name(), "session codec selected");

    let monitor = if args.monitor == 0 {
        windows_capture::monitor::Monitor::primary()
    } else {
        windows_capture::monitor::Monitor::from_index(args.monitor)
    }
    .map_err(|error| format!("monitor {}: {error:?}", args.monitor))?;
    let width = monitor
        .width()
        .map_err(|error| format!("monitor width: {error:?}"))?;
    let height = monitor
        .height()
        .map_err(|error| format!("monitor height: {error:?}"))?;
    let width = width & !1;
    let height = height & !1;
    let target_width = u32::from(hello.width).clamp(320, width) & !1;
    let target_height = u32::from(hello.height).clamp(180, height) & !1;
    let fps = u32::from(hello.fps.max(1))
        .min(args.fps.max(1))
        .clamp(1, 240);
    let bitrate_kbps = hello
        .bitrate_kbps
        .max(1_000)
        .min(args.bitrate_kbps.max(1_000));
    let target_bitrate_bps = bitrate_kbps.saturating_mul(1_000);

    if let (Some(_), true) = (media_token, hello.use_udp()) {
        tracing::info!(%peer, "paired session using authenticated OPV2 UDP");
    }
    // A client that asked for per-session keys gets a fresh nonce; the ack carries it
    // inside the pinned TLS channel. Older clients keep the token-only key.
    // A device session already has both halves from the TLS exporter, so its
    // nonce is the one the client will use, not a new one.
    let session_nonce = if media_token.is_some() && hello.use_udp() && hello.wants_session_keys() {
        match media_nonce {
            Some(nonce) => Some(*nonce),
            None => match orchardpane_transport::new_session_nonce() {
                Ok(nonce) => Some(nonce),
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        "session nonce unavailable; using the pairing-token key"
                    );
                    None
                }
            },
        }
    } else {
        None
    };
    let sender = if hello.use_udp() {
        let udp_port = hello.udp_port.unwrap_or(0);
        let session_id = hello.udp_session.unwrap_or(0);
        let peer_addr = SocketAddr::new(peer.ip(), udp_port);
        let config = SenderConfig {
            session_id,
            peer: peer_addr,
            target_bitrate_bps,
            data_shards: 10,
            // HEVC and AV1 are far less tolerant of a missing reference than
            // H.264; AV1 additionally loses the whole temporal unit's frame
            // header with any lost shard.
            // Spend the extra Wi-Fi airtime on two additional parity shards;
            // the receiver still drops a bad frame and requests an IDR if even
            // this cannot reconstruct it.
            parity_shards: if codec == codec::WIRE_H264 { 2 } else { 4 },
            // Keep the interactive queue short. The old eight-frame queue
            // could hold ~133 ms of stale video after a drawing burst.
            queue_frames: 4,
            max_datagram_size: MAX_DATAGRAM_SIZE,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
        };
        let created = match (media_token, session_nonce.as_ref()) {
            (Some(token), Some(nonce)) => {
                ThreadedSender::new_authenticated_session(config, token, nonce)
            }
            (Some(token), None) => ThreadedSender::new_authenticated(config, token),
            (None, _) => ThreadedSender::new(config),
        };
        match created {
            Ok(sender) => Some(Arc::new(sender)),
            Err(error) => {
                tracing::warn!(?error, "OPV2 sender failed; falling back to TCP video");
                None
            }
        }
    } else {
        None
    };
    let transport = u8::from(sender.is_some());
    // An authenticated sender reads sealed client NACKs from its UDP socket.
    let uplink_flags = if sender.is_some() && media_token.is_some() {
        UPLINK_NACK
            | if session_nonce.is_some() {
                orchardpane_transport::SESSION_KEYS
            } else {
                0
            }
    } else {
        0
    };
    // Only advertise the nonce when a sender exists to use it.
    let session_nonce = session_nonce.filter(|_| sender.is_some());
    if session_nonce.is_some() {
        tracing::info!(%peer, "OPV2 media sealed with a per-session key");
    }
    let force_keyframe = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(MediaSink {
        sender: sender.clone(),
        write_tx: packet_tx.clone(),
        last_timing_us: AtomicU64::new(0),
        ready: AtomicBool::new(false),
        codec,
        force_keyframe: Arc::clone(&force_keyframe),
        last_dropped_frames: AtomicU64::new(0),
        parameter_sets: Mutex::new(HashMap::new()),
    });
    send_ack_with_nonce(
        &packet_tx,
        0,
        codec,
        u16::try_from(target_width).unwrap_or(0),
        u16::try_from(target_height).unwrap_or(0),
        u16::try_from(fps).unwrap_or(0),
        0,
        width as f32,
        height as f32,
        transport,
        sender.as_ref().map_or(0, |sender| sender.local_port()),
        uplink_flags,
        session_nonce.as_ref(),
    )
    .await;
    // Signed introductions and revocations go right after the ack, before any
    // video. Receiving never needs an unlock; sending does, which is why a
    // failure is non-fatal for the session.
    if let Some(trust) = trust {
        match trust.runtime.records_for(&trust.peer_key) {
            Ok(records) => {
                tracing::info!(count = records.len(), %peer, "sending signed trust records");
                for record in records {
                    if packet_tx
                        .send(protocol::packet(TYPE_TRUST, 0, &record))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Err(error) => tracing::warn!(%error, %peer, "could not build trust records"),
        }
        if let Some(hub) = trust.approvals.as_ref() {
            if let Some(pending) = hub.pending() {
                if packet_tx
                    .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &pending))
                    .await
                    .is_err()
                {
                    tracing::debug!(%peer, "could not send the pending approval request");
                }
            }
            let mut requests = hub.subscribe();
            let tx = packet_tx.clone();
            tokio::spawn(async move {
                while let Ok(request) = requests.recv().await {
                    if tx
                        .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &request))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    }
    // The ACK is now queued ahead of every timing/video packet. Arm the gate
    // before capture starts so no early encoded frame can precede the ACK.
    sink.ready.store(true, Ordering::Release);
    // Control 21 picks off / PCM / Opus; audio starts off.
    let audio_mode = Arc::new(AtomicU8::new(AudioMode::Off as u8));
    let audio_stop = Arc::new(AtomicBool::new(false));
    // Audio and video share one session epoch so both PTS streams land on the
    // same client playout clock.
    let epoch_us = Arc::new(AtomicU64::new(host_monotonic_us()));
    let audio_bitrate_bps = i32::try_from(args.audio_bitrate_kbps.saturating_mul(1_000))
        .unwrap_or(crate::opus::DEFAULT_BITRATE_BPS);
    let audio_capture = match AudioCapture::start(
        AudioOutput {
            packet_tx: audio_tx.clone(),
            sender: sender.clone(),
        },
        Arc::clone(&audio_mode),
        Arc::clone(&audio_stop),
        Arc::clone(&epoch_us),
        audio_bitrate_bps,
        args.audio_redundancy,
    ) {
        Ok(capture) => Some(capture),
        Err(error) => {
            tracing::warn!(%error, "system audio capture unavailable");
            None
        }
    };
    let audio_available = audio_capture.is_some();
    let opus_offered = audio_available && args.opus && crate::opus::available();
    let capabilities = protocol::capabilities_packet(
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        audio_available,
        opus_offered,
    );
    if let Err(error) = packet_tx.send(capabilities).await {
        tracing::debug!(?error, "packet_tx.send failed");
    }

    let flags = Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe,
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::clone(&epoch_us),
        sink,
        fps,
        bitrate_bps: target_bitrate_bps,
        desired_width: std::sync::atomic::AtomicU32::new(target_width),
        desired_height: std::sync::atomic::AtomicU32::new(target_height),
        desired_bitrate_bps: std::sync::atomic::AtomicU32::new(target_bitrate_bps),
        desired_fps: std::sync::atomic::AtomicU32::new(fps),
        codec,
        encode_quality: args.encode_quality,
    });
    let mut capture: Option<WindowsCaptureControl> =
        match WindowsCapture::start(monitor, flags.clone()) {
            Ok(control) => Some(control),
            Err(error) => {
                tracing::error!(%error, "capture failed to start");
                None
            }
        };
    tracing::info!(
        source_width = width,
        source_height = height,
        width = target_width,
        height = target_height,
        fps,
        bitrate_kbps,
        transport,
        codec,
        "streaming"
    );

    let mut injector = InputInjector::new(0, 0, width, height);
    if access.view_only {
        tracing::info!(%peer, "viewer is watch-only; input and clipboard are ignored");
    } else if access.control_after > Instant::now() {
        tracing::info!(%peer, "one-off viewer gets control after the ten-second wait");
    }
    // Opt-in input diagnostics for end-to-end tests. Mouse movement is
    // high-rate, so only every 60th move is logged; clicks, wheel, and keys
    // are always logged.
    let log_input =
        args.log_input || std::env::var("ORCHARD_LOG_INPUT").is_ok_and(|value| value == "1");
    if log_input {
        tracing::info!(%peer, "input diagnostics enabled for this session");
    }
    let mut mouse_events = 0u64;
    let stats_task = sender.clone().map(|sender| {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));
            interval.tick().await;
            loop {
                interval.tick().await;
                log_sender_stats(&sender, "OPV2 sender stats");
            }
        })
    });

    let result = loop {
        let (kind, payload) = match protocol::read_packet(&mut read_half).await {
            Ok(packet) => packet,
            Err(error) => break Err(format!("read packet: {error}")),
        };
        let control = !access.view_only && Instant::now() >= access.control_after;
        let permission = GuestPermission {
            allow_mouse: control,
            allow_keyboard: control,
            allow_clipboard: control,
        };
        if log_input {
            tracing::debug!(%peer, kind, length = payload.len(), "input packet");
        }
        match kind {
            TYPE_MOUSE => {
                if let Some(event) = MouseEvent::parse(&payload) {
                    mouse_events = mouse_events.wrapping_add(1);
                    if log_input
                        && (event.action != 0
                            || event.buttons != 0
                            || mouse_events.is_multiple_of(60))
                    {
                        tracing::info!(
                            %peer,
                            x = event.x,
                            y = event.y,
                            buttons = event.buttons,
                            action = event.action,
                            scroll_x = event.scroll_x,
                            scroll_y = event.scroll_y,
                            "input: mouse"
                        );
                    }
                    if event.action == 4 {
                        // Pointer-locked gaming path: x/y carry signed pixel
                        // deltas; buttons and wheel are applied atomically.
                        // A local viewer would read the injected movement back
                        // as new pointer-lock input and drive the cursor into a
                        // feedback loop, so require a remote client.
                        if !local_client {
                            injector.inject_relative_pointer(
                                rfb_buttons(event.buttons),
                                event.x.cast_signed(),
                                event.y.cast_signed(),
                                event.scroll_x,
                                event.scroll_y,
                                &permission,
                            );
                        }
                    } else {
                        injector.inject_pointer(
                            rfb_buttons(event.buttons),
                            event.x,
                            event.y,
                            &permission,
                        );
                        if event.action == 3 {
                            injector.inject_scroll(event.scroll_x, event.scroll_y, &permission);
                        }
                    }
                }
            }
            TYPE_KEY => {
                if let Some(event) = KeyEvent::parse(&payload) {
                    if log_input {
                        tracing::info!(
                            %peer,
                            down = event.down,
                            keysym = %format!("0x{:04x}", event.keysym),
                            "input: key"
                        );
                    }
                    injector.inject_key(event.down, event.keysym, &permission);
                }
            }
            TYPE_GAMEPAD if control => {
                if let Some(event) = GamepadEvent::parse(&payload) {
                    if log_input {
                        tracing::debug!(
                            %peer,
                            id = event.id,
                            buttons = event.buttons,
                            lt = event.left_trigger,
                            rt = event.right_trigger,
                            lx = event.left_stick_x,
                            ly = event.left_stick_y,
                            "input: gamepad"
                        );
                    }
                }
            }
            TYPE_TRUST => {
                if let Some(trust) = trust {
                    match trust.runtime.apply_record(&payload) {
                        Ok(Some(event)) => {
                            tracing::info!(?event, %peer, "applied a signed trust record");
                        }
                        Ok(None) => {
                            tracing::debug!(%peer, "trust record applied without a change");
                        }
                        Err(error) => tracing::warn!(%error, %peer, "refused a trust record"),
                    }
                }
            }
            TYPE_APPROVAL => {
                if let Some(hub) = trust.and_then(|trust| trust.approvals.as_ref()) {
                    match hub.submit(&payload) {
                        Ok(event) => {
                            tracing::info!(?event, %peer, "a trusted device approved one-off access");
                        }
                        Err(error) => tracing::warn!(%error, %peer, "refused an approval"),
                    }
                }
            }
            TYPE_CONTROL => {
                if let Some(event) = ControlEvent::parse(&payload) {
                    match event.command {
                        CONTROL_REQUEST_CAPABILITIES => {
                            let capabilities = protocol::capabilities_packet(
                                u16::try_from(width).unwrap_or(0),
                                u16::try_from(height).unwrap_or(0),
                                audio_available,
                                opus_offered,
                            );
                            if let Err(error) = packet_tx.send(capabilities).await {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        CONTROL_AUDIO => {
                            let mode = AudioMode::from_control(event.value, opus_offered);
                            let previous = audio_mode.swap(mode as u8, Ordering::Relaxed);
                            if previous != mode as u8 {
                                let route = match (mode, sender.is_some()) {
                                    (AudioMode::Opus, true) => " over OPV2 UDP",
                                    (AudioMode::Opus, false) => " over TCP",
                                    _ => "",
                                };
                                tracing::info!(
                                    value = event.value,
                                    "client audio: {}{route}",
                                    mode.name()
                                );
                            }
                        }
                        CONTROL_CLIPBOARD_READ if permission.allow_clipboard => {
                            let text = crate::clipboard::read_text().unwrap_or_default();
                            tracing::info!(bytes = text.len(), "clipboard read");
                            if let Err(error) =
                                packet_tx.send(protocol::clipboard_packet(&text)).await
                            {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        _ => handle_control(event, &flags, sender.as_ref(), fps, bitrate_kbps),
                    }
                }
            }
            TYPE_CLIPBOARD if permission.allow_clipboard => {
                if payload.len() <= protocol::CLIPBOARD_LIMIT {
                    match String::from_utf8(payload) {
                        Ok(text) => {
                            if crate::clipboard::write_text(&text) {
                                tracing::info!(bytes = text.len(), "clipboard updated");
                            } else {
                                tracing::warn!("clipboard update failed");
                                if let Err(error) = packet_tx
                                    .send(protocol::notice_packet(
                                        "Could not update the host clipboard",
                                    ))
                                    .await
                                {
                                    tracing::debug!(?error, "packet_tx.send failed");
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "clipboard payload is not UTF-8");
                        }
                    }
                }
            }
            TYPE_PING => {
                let client_send = read_u64(&payload, 0).unwrap_or(0);
                let recv = host_monotonic_us();
                if let Err(error) = packet_tx.try_send(protocol::pong_packet(
                    client_send,
                    recv,
                    host_monotonic_us(),
                )) {
                    tracing::debug!(?error, "packet_tx.try_send failed");
                }
            }
            TYPE_NACK => {
                if let (Some(sender), Some(event)) = (&sender, NackEvent::parse(&payload)) {
                    if let Err(error) = sender.nack(NackRequest {
                        frame_id: event.frame_id,
                        pts_us: 0,
                        fec_group_id: event.group_id,
                        indices: event.indices,
                    }) {
                        tracing::debug!(?error, "sender.nack failed");
                    }
                }
            }
            TYPE_FEEDBACK => {
                if let (Some(sender), Some(event)) = (&sender, FeedbackEvent::parse(&payload)) {
                    tracing::debug!(
                        received = event.received_packets,
                        lost = event.lost_packets,
                        nacks = event.nack_requests,
                        recovered = event.fec_recovered_packets,
                        rtt_ms = event.rtt_ms,
                        gap_p95_ms = event.arrival_gap_p95_ms,
                        decode_queue = event.decode_queue,
                        playout_queue = event.playout_queue,
                        "receiver report"
                    );
                    let report = ReceiverReport {
                        received_packets: event.received_packets,
                        lost_packets: event.lost_packets,
                        nack_requests: event.nack_requests,
                        fec_recovered_packets: event.fec_recovered_packets,
                        rtt_ms: event.rtt_ms,
                        arrival_gap_p95_ms: event.arrival_gap_p95_ms,
                        decode_queue: event.decode_queue,
                        playout_queue: event.playout_queue,
                    };
                    match sender.feedback(report) {
                        Ok(decision) if decision.changed => {
                            let width = scaled_dimension(target_width, decision.resolution_percent);
                            let height =
                                scaled_dimension(target_height, decision.resolution_percent);
                            // The sender applies parity itself. Only a new
                            // bitrate or size needs NVENC, and its restart
                            // sends the IDR; a parity-only change must not.
                            if store_encoder_target(
                                &flags,
                                width,
                                height,
                                decision.target_bitrate_bps,
                            ) {
                                tracing::info!(
                                    width,
                                    height,
                                    bitrate_bps = decision.target_bitrate_bps,
                                    parity = decision.fec_parity_shards,
                                    resolution_percent = decision.resolution_percent,
                                    reason = ?decision.reason,
                                    trigger = ?decision.trigger,
                                    loss_per_mille = decision.loss_per_mille,
                                    nack_per_mille = decision.nack_per_mille,
                                    rtt_ms = event.rtt_ms,
                                    rtt_floor_ms = decision.rtt_floor_ms,
                                    gap_p95_ms = event.arrival_gap_p95_ms,
                                    received = event.received_packets,
                                    "ABR reconfiguring NVENC"
                                );
                            } else {
                                tracing::debug!(
                                    parity = decision.fec_parity_shards,
                                    reason = ?decision.reason,
                                    "ABR changed FEC parity only"
                                );
                            }
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(?error, "ABR feedback rejected"),
                    }
                }
            }
            _ => {}
        }
    };

    if let Some(task) = stats_task {
        task.abort();
    }
    if let Some(sender) = &sender {
        log_sender_stats(sender, "OPV2 sender stats at session end");
    }
    flags.stop.store(true, Ordering::Relaxed);
    if let Some(control) = capture.take() {
        control.stop();
    }
    audio_mode.store(AudioMode::Off as u8, Ordering::Relaxed);
    audio_stop.store(true, Ordering::Relaxed);
    if let Some(audio) = audio_capture {
        audio.stop();
    }
    injector.release_all();
    writer.abort();
    result
}

fn log_sender_stats(sender: &ThreadedSender, message: &'static str) {
    let stats = sender.stats();
    tracing::info!(
        frames_sent = stats.frames_sent,
        packets_sent = stats.packets_sent,
        bytes_sent = stats.bytes_sent,
        dropped_frames = stats.dropped_frames,
        dropped_packets = stats.dropped_packets,
        retransmits = stats.retransmits,
        send_errors = stats.send_errors,
        uplink_nacks = stats.uplink_nacks,
        "{message}"
    );
}

/// Stores a new NVENC target. Returns false when it equals the current one,
/// so the capture thread neither restarts the encoder nor sends an IDR.
fn store_encoder_target(flags: &CaptureFlags, width: u32, height: u32, bitrate_bps: u32) -> bool {
    let unchanged = flags.desired_width.load(Ordering::Relaxed) == width
        && flags.desired_height.load(Ordering::Relaxed) == height
        && flags.desired_bitrate_bps.load(Ordering::Relaxed) == bitrate_bps;
    if unchanged {
        return false;
    }
    flags.desired_width.store(width, Ordering::Relaxed);
    flags.desired_height.store(height, Ordering::Relaxed);
    flags
        .desired_bitrate_bps
        .store(bitrate_bps, Ordering::Relaxed);
    true
}

/// Scales a negotiated dimension by an ABR rung while keeping it even.
fn scaled_dimension(base: u32, percent: u8) -> u32 {
    let percent = u32::from(percent.clamp(50, 100));
    (base.saturating_mul(percent) / 100).max(2) & !1
}

fn handle_control(
    event: ControlEvent,
    flags: &CaptureFlags,
    sender: Option<&Arc<ThreadedSender>>,
    fps: u32,
    bitrate_kbps: u32,
) {
    match event.command {
        CONTROL_REQUEST_KEYFRAME => {
            flags.force_keyframe.store(true, Ordering::Relaxed);
        }
        CONTROL_SET_BITRATE => {
            let kbps = event.value.clamp(1_000, bitrate_kbps.max(1_000));
            let bps = kbps.saturating_mul(1_000);
            flags.desired_bitrate_bps.store(bps, Ordering::Relaxed);
            flags.force_keyframe.store(true, Ordering::Relaxed);
            if let Some(sender) = sender {
                if let Err(error) = sender.set_bitrate(bps) {
                    tracing::warn!(?error, "client bitrate request rejected by sender");
                }
            }
            tracing::info!(
                requested_kbps = kbps,
                current_kbps = bitrate_kbps,
                "client requested a new bitrate; restarting NVENC"
            );
        }
        CONTROL_SET_FPS => {
            let requested = event.value.clamp(1, 240);
            flags
                .desired_fps
                .store(requested, std::sync::atomic::Ordering::Relaxed);
            tracing::info!(
                requested,
                current = fps,
                "client requested a new frame rate; NVENC will reconfigure"
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_ack(
    tx: &mpsc::Sender<Vec<u8>>,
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
) {
    send_ack_with_nonce(
        tx,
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
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn send_ack_with_nonce(
    tx: &mpsc::Sender<Vec<u8>>,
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
) {
    let packet = protocol::hello_ack_with_nonce(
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
        session_nonce,
    );
    if let Err(error) = tx.send(packet).await {
        tracing::debug!(?error, "tx.send failed");
    }
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

/// Converts an OrchardStream mouse button mask (1 left, 2 right, 4 middle) to the
/// VNC convention the input injector uses (1 left, 2 middle, 4 right). Passing the
/// mask through unchanged swapped right and middle clicks.
fn rfb_buttons(buttons: u8) -> u8 {
    (buttons & 1) | ((buttons & 2) << 1) | ((buttons & 4) >> 1) | (buttons & !7)
}

fn ensure_parameter_sets(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
    codec: u8,
) -> Option<Vec<u8>> {
    if codec == codec::WIRE_AV1 {
        return ensure_av1_sequence_header(cache, data, keyframe);
    }
    let units = parameter_set_ranges(data, codec);
    let mut cache = cache.lock().ok()?;
    let required: &[u8] = if codec == 2 { &[32, 33, 34] } else { &[7, 8] };
    let mut present = [false; 3];
    for (nal_type, start, end) in units {
        cache.insert((codec, nal_type), data[start..end].to_vec());
        if let Some(index) = required.iter().position(|type_id| *type_id == nal_type) {
            present[index] = true;
        }
    }
    if !keyframe {
        return None;
    }
    // An encoder may emit a keyframe with only a subset of the parameter sets.
    // The client needs all of them before it can build a decoder; prepend the
    // missing cached sets instead of sending an unusable keyframe.
    let mut augmented = Vec::new();
    for (index, type_id) in required.iter().enumerate() {
        if !present[index] {
            if let Some(set) = cache.get(&(codec, *type_id)) {
                augmented.extend_from_slice(set);
            }
        }
    }
    if augmented.is_empty() {
        return None;
    }
    augmented.extend_from_slice(data);
    Some(augmented)
}

/// AV1 counterpart of [`ensure_parameter_sets`]: remembers the sequence header
/// and re-inserts it into a keyframe that lacks one. A temporal unit that does
/// not parse is forwarded untouched.
fn ensure_av1_sequence_header(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
) -> Option<Vec<u8>> {
    let mut cache = cache.lock().ok()?;
    let key = (codec::WIRE_AV1, av1::OBU_SEQUENCE_HEADER);
    if let Some(header) = av1::find_sequence_header(data) {
        cache.insert(key, header.to_vec());
        return None;
    }
    if !keyframe {
        return None;
    }
    let header = cache.get(&key)?;
    av1::insert_sequence_header(data, header)
}

fn parameter_set_ranges(data: &[u8], codec: u8) -> Vec<(u8, usize, usize)> {
    let mut output = Vec::new();
    for (start, header, end) in nal_ranges(data) {
        let unit = data[header];
        let nal_type = if codec == 2 {
            (unit >> 1) & 0x3F
        } else {
            unit & 0x1F
        };
        let wanted = if codec == 2 {
            matches!(nal_type, 32..=34)
        } else {
            matches!(nal_type, 7 | 8)
        };
        if wanted {
            output.push((nal_type, start, end));
        }
    }
    output
}

fn nal_ranges(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 {
            if data[index + 2] == 1 {
                starts.push((index, index + 3));
                index += 3;
                continue;
            }
            if index + 3 < data.len() && data[index + 2] == 0 && data[index + 3] == 1 {
                starts.push((index, index + 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    let mut ranges = Vec::with_capacity(starts.len());
    for (position, (start, header)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map_or(data.len(), |(next, _)| *next);
        if *header < end {
            ranges.push((*start, *header, end));
        }
    }
    ranges
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    #[test]
    fn stream_buttons_map_to_the_injector_convention() {
        // left stays left
        assert_eq!(rfb_buttons(1), 1);
        // protocol right (2) becomes the injector's right (4), middle (4) becomes 2
        assert_eq!(rfb_buttons(2), 4);
        assert_eq!(rfb_buttons(4), 2);
        assert_eq!(rfb_buttons(1 | 2 | 4), 7);
        assert_eq!(rfb_buttons(0), 0);
    }

    use super::*;

    #[tokio::test]
    async fn timing_packet_cannot_leave_before_the_ack_gate_opens() {
        let (tx, mut rx) = mpsc::channel(8);
        let sink = MediaSink {
            sender: None,
            write_tx: tx.clone(),
            last_timing_us: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            codec: 1,
            force_keyframe: Arc::new(AtomicBool::new(false)),
            last_dropped_frames: AtomicU64::new(0),
            parameter_sets: Mutex::new(HashMap::new()),
        };
        send_ack(&tx, 0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 0, 0, 0).await;
        sink.deliver(b"frame", true, 10, 100, 200);
        let ack = rx.recv().await.expect("ack");
        assert_eq!(ack[4], protocol::TYPE_ACK);
        let video = rx.recv().await.expect("video");
        assert_eq!(video[4], protocol::TYPE_VIDEO);
        assert!(
            rx.try_recv().is_err(),
            "unarmed sink must not emit a timing packet"
        );

        sink.ready.store(true, Ordering::Release);
        sink.deliver(b"frame", false, 11, 200, 900_000);
        assert_eq!(rx.recv().await.expect("video")[4], protocol::TYPE_VIDEO);
        assert_eq!(rx.recv().await.expect("timing")[4], protocol::TYPE_TIMING);
    }

    #[test]
    fn parity_only_abr_change_leaves_the_encoder_alone() {
        let (tx, _rx) = mpsc::channel(1);
        let flags = CaptureFlags {
            stop: Arc::new(AtomicBool::new(false)),
            force_keyframe: Arc::new(AtomicBool::new(false)),
            wgc_closed: Arc::new(AtomicBool::new(false)),
            epoch_us: Arc::new(AtomicU64::new(0)),
            sink: Arc::new(MediaSink {
                sender: None,
                write_tx: tx,
                last_timing_us: AtomicU64::new(0),
                ready: AtomicBool::new(false),
                codec: 1,
                force_keyframe: Arc::new(AtomicBool::new(false)),
                last_dropped_frames: AtomicU64::new(0),
                parameter_sets: Mutex::new(HashMap::new()),
            }),
            fps: 30,
            bitrate_bps: 8_000_000,
            desired_width: std::sync::atomic::AtomicU32::new(1280),
            desired_height: std::sync::atomic::AtomicU32::new(720),
            desired_bitrate_bps: std::sync::atomic::AtomicU32::new(8_000_000),
            desired_fps: std::sync::atomic::AtomicU32::new(30),
            codec: 1,
            encode_quality: false,
        };
        assert!(!store_encoder_target(&flags, 1280, 720, 8_000_000));
        assert!(store_encoder_target(&flags, 1280, 720, 6_800_000));
        assert_eq!(flags.desired_bitrate_bps.load(Ordering::Relaxed), 6_800_000);
        assert!(store_encoder_target(&flags, 960, 540, 6_800_000));
        assert_eq!(flags.desired_width.load(Ordering::Relaxed), 960);
        assert!(
            !flags.force_keyframe.load(Ordering::Relaxed),
            "the NVENC restart, not the ABR handler, sends the IDR"
        );
    }

    #[test]
    fn viewer_slots_cap_concurrency_and_free_on_drop() {
        let active = Arc::new(AtomicUsize::new(0));
        let first = ViewerSlot::acquire(&active, 2).expect("first slot");
        let second = ViewerSlot::acquire(&active, 2).expect("second slot");
        assert!(ViewerSlot::acquire(&active, 2).is_none(), "cap reached");
        drop(first);
        let third = ViewerSlot::acquire(&active, 2).expect("slot freed by drop");
        drop((second, third));
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn abr_resolution_ladder_matches_720p_rungs() {
        assert_eq!(scaled_dimension(1280, 100), 1280);
        assert_eq!(scaled_dimension(1280, 75), 960);
        assert_eq!(scaled_dimension(1280, 50), 640);
        assert_eq!(scaled_dimension(720, 100), 720);
        assert_eq!(scaled_dimension(720, 75), 540);
        assert_eq!(scaled_dimension(720, 50), 360);
    }

    #[test]
    fn av1_keyframe_without_sequence_header_gets_the_cached_one() {
        let cache = Mutex::new(HashMap::new());
        let td = [0x12, 0x00];
        let seq = [0x0A, 0x03, 0xAA, 0xBB, 0xCC];
        let frame = [0x32, 0x02, 0x01, 0x02];
        let first = [td.as_slice(), seq.as_slice(), frame.as_slice()].concat();
        let bare = [td.as_slice(), frame.as_slice()].concat();

        // Nothing cached yet, so a bare keyframe is forwarded untouched.
        assert!(ensure_parameter_sets(&cache, &bare, true, 3).is_none());
        assert!(ensure_parameter_sets(&cache, &first, true, 3).is_none());
        let fixed = ensure_parameter_sets(&cache, &bare, true, 3).expect("cached header");
        assert_eq!(fixed, first);
        // Delta frames are never rewritten.
        assert!(ensure_parameter_sets(&cache, &bare, false, 3).is_none());
        // Unparseable data is passed through.
        assert!(ensure_parameter_sets(&cache, &[0x80, 0x00], true, 3).is_none());
    }

    #[test]
    fn partial_keyframe_gets_missing_parameter_sets_prepended() {
        let cache = Mutex::new(HashMap::new());
        // HEVC NAL headers: VPS=32, SPS=33, PPS=34, IDR=19.
        let vps: [u8; 6] = [0, 0, 0, 1, 0x40, 0x01];
        let sps: [u8; 6] = [0, 0, 0, 1, 0x42, 0x01];
        let pps: [u8; 6] = [0, 0, 0, 1, 0x44, 0x01];
        let idr: [u8; 6] = [0, 0, 0, 1, 0x26, 0x01];
        let full = [
            vps.as_slice(),
            sps.as_slice(),
            pps.as_slice(),
            idr.as_slice(),
        ]
        .concat();
        let partial = [vps.as_slice(), sps.as_slice(), idr.as_slice()].concat();

        assert!(ensure_parameter_sets(&cache, &full, true, 2).is_none());
        let augmented = ensure_parameter_sets(&cache, &partial, true, 2).expect("missing PPS");
        assert!(augmented.starts_with(&pps));
        assert_eq!(&augmented[pps.len()..], partial.as_slice());
    }
}
