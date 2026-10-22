//! Single-client OrchardStream Windows host.
//!
//! WGC captures the primary monitor as BGRA8, NVENC encodes H.264 Annex-B,
//! and the shared OPV2 Rust sender transports FEC-protected UDP datagrams. The
//! same TCP connection carries input, control, NACKs, receiver reports, ping,
//! and timing samples.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use orchardpane_bonjour_discovery::HostAdvertiser;
use orchardpane_input_injector::{GuestPermission, InputInjector};
use orchardpane_transport::{NackRequest, SenderConfig, ThreadedSender, MAX_DATAGRAM_SIZE};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::capture::{
    host_monotonic_us, CaptureFlags, FrameSink, WindowsCapture, WindowsCaptureControl,
};
use crate::protocol::{
    self, ControlEvent, FeedbackEvent, Hello, KeyEvent, MouseEvent, NackEvent,
    CONTROL_REQUEST_KEYFRAME, CONTROL_SET_BITRATE, CONTROL_SET_FPS, TYPE_CONTROL, TYPE_FEEDBACK,
    TYPE_HELLO, TYPE_KEY, TYPE_MOUSE, TYPE_NACK, TYPE_PING,
};

#[derive(Debug, Clone)]
pub struct HostArgs {
    pub bind: String,
    pub port: u16,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: usize,
    pub log_input: bool,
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
        }
    }
}

pub async fn run(args: HostArgs) -> Result<(), String> {
    tracing::info!(
        fps = args.fps,
        bitrate_kbps = args.bitrate_kbps,
        monitor = args.monitor,
        log_input = args.log_input,
        "host arguments"
    );
    let listener = TcpListener::bind((args.bind.as_str(), args.port))
        .await
        .map_err(|error| format!("bind {}:{}: {error}", args.bind, args.port))?;
    tracing::info!(addr = %listener.local_addr().map(|addr| addr.to_string()).unwrap_or_default(), "OrchardStream Windows NVENC host listening");
    tracing::info!("select OPV2 UDP in the viewer for the lowest latency path");

    let instance_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    let host_uuid = format!("windows-{}", instance_name.to_ascii_lowercase());
    let _advertiser = match HostAdvertiser::register_orchard(
        &instance_name,
        args.port,
        &host_uuid,
        "windows",
        "hevc,h264",
        args.fps,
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

    loop {
        let (stream, peer) = listener
            .accept()
            .await
            .map_err(|error| format!("accept: {error}"))?;
        tracing::info!(%peer, "client connected");
        if let Err(error) = serve_client(stream, &args).await {
            tracing::warn!(%peer, %error, "client session ended with error");
        }
        tracing::info!(%peer, "client disconnected");
    }
}

struct MediaSink {
    sender: Option<Arc<ThreadedSender>>,
    write_tx: mpsc::Sender<Vec<u8>>,
    last_timing_us: AtomicU64,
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
        let pts_u32 = u32::try_from(pts_us).unwrap_or(0);
        if let Some(sender) = &self.sender {
            if let Err(error) = sender.send_frame(data, pts_u32, keyframe) {
                tracing::debug!(?error, "OPV2 sender queue rejected a frame");
            }
        } else {
            let _ = self
                .write_tx
                .try_send(protocol::video_packet(pts_us, keyframe, data));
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
            let _ = self.write_tx.try_send(protocol::timing_packet(
                pts_u32,
                capture_host_us,
                send_host_us,
                encode_us,
            ));
        }
    }
}

async fn serve_client(stream: TcpStream, args: &HostArgs) -> Result<(), String> {
    stream
        .set_nodelay(true)
        .map_err(|error| format!("set TCP_NODELAY: {error}"))?;
    let peer = stream
        .peer_addr()
        .map_err(|error| format!("peer address: {error}"))?;
    let local_client = peer.ip().is_loopback()
        || orchardpane_bonjour_discovery::get_local_ip_set().contains(&peer.ip());
    if local_client {
        tracing::warn!(
            %peer,
            "local loopback client: relative mouse injection is disabled to prevent cursor feedback"
        );
    }
    let (mut read_half, mut write_half) = stream.into_split();
    let (packet_tx, mut packet_rx) = mpsc::channel::<Vec<u8>>(64);
    let writer = tokio::spawn(async move {
        while let Some(packet) = packet_rx.recv().await {
            if write_half.write_all(&packet).await.is_err() {
                break;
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
        send_ack(&packet_tx, 3, 1, 0, 0, 0, 0, 0.0, 0.0, 0).await;
        return Err(format!("unsupported protocol version {}", hello.version));
    }
    let codec = match hello.codec {
        1 | 2 => hello.codec,
        other => {
            send_ack(&packet_tx, 2, 1, 0, 0, 0, 0, 0.0, 0.0, 0).await;
            return Err(format!("codec {other} is unsupported"));
        }
    };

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
    let fps = u32::from(hello.fps.max(1))
        .min(args.fps.max(1))
        .clamp(1, 240);
    let bitrate_kbps = hello
        .bitrate_kbps
        .max(1_000)
        .min(args.bitrate_kbps.max(1_000));
    let target_bitrate_bps = bitrate_kbps.saturating_mul(1_000);

    let sender = if hello.use_udp() {
        let udp_port = hello.udp_port.unwrap_or(0);
        let session_id = hello.udp_session.unwrap_or(0);
        let peer_addr = SocketAddr::new(peer.ip(), udp_port);
        match ThreadedSender::new(SenderConfig {
            session_id,
            peer: peer_addr,
            target_bitrate_bps,
            data_shards: 10,
            // HEVC is far less tolerant of a missing reference than H.264.
            // Spend the extra Wi-Fi airtime on two additional parity shards;
            // the receiver still drops a bad frame and requests an IDR if even
            // this cannot reconstruct it.
            parity_shards: if codec == 2 { 4 } else { 2 },
            queue_frames: 8,
            max_datagram_size: MAX_DATAGRAM_SIZE,
        }) {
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
    send_ack(
        &packet_tx,
        0,
        codec,
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        u16::try_from(fps).unwrap_or(0),
        0,
        width as f32,
        height as f32,
        transport,
    )
    .await;

    let sink = Arc::new(MediaSink {
        sender: sender.clone(),
        write_tx: packet_tx.clone(),
        last_timing_us: AtomicU64::new(0),
    });
    let flags = Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe: Arc::new(AtomicBool::new(false)),
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::new(AtomicU64::new(0)),
        sink,
        fps,
        bitrate_bps: target_bitrate_bps,
        codec,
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
        width,
        height,
        fps,
        bitrate_kbps,
        transport,
        codec,
        "streaming"
    );

    let mut injector = InputInjector::new(0, 0, width, height);
    let permission = GuestPermission {
        allow_mouse: true,
        allow_keyboard: true,
        allow_clipboard: false,
    };
    // Opt-in input diagnostics for end-to-end tests. Mouse movement is
    // high-rate, so only every 60th move is logged; clicks, wheel, and keys
    // are always logged.
    let log_input =
        args.log_input || std::env::var("ORCHARD_LOG_INPUT").is_ok_and(|value| value == "1");
    if log_input {
        tracing::info!(%peer, "input diagnostics enabled for this session");
    }
    let mut mouse_events = 0u64;

    let result = loop {
        let (kind, payload) = match protocol::read_packet(&mut read_half).await {
            Ok(packet) => packet,
            Err(error) => break Err(format!("read packet: {error}")),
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
                                event.buttons,
                                event.x.cast_signed(),
                                event.y.cast_signed(),
                                event.scroll_x,
                                event.scroll_y,
                                &permission,
                            );
                        }
                    } else {
                        let mut mask = event.buttons;
                        if event.action == 3 {
                            if event.scroll_y > 0 {
                                mask |= 8;
                            } else if event.scroll_y < 0 {
                                mask |= 16;
                            }
                            if event.scroll_x < 0 {
                                mask |= 32;
                            } else if event.scroll_x > 0 {
                                mask |= 64;
                            }
                        }
                        injector.inject_pointer(mask, event.x, event.y, &permission);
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
            TYPE_CONTROL => {
                if let Some(event) = ControlEvent::parse(&payload) {
                    handle_control(event, &flags, fps, bitrate_kbps);
                }
            }
            TYPE_PING => {
                let client_send = read_u64(&payload, 0).unwrap_or(0);
                let recv = host_monotonic_us();
                let _ = packet_tx.try_send(protocol::pong_packet(
                    client_send,
                    recv,
                    host_monotonic_us(),
                ));
            }
            TYPE_NACK => {
                if let (Some(sender), Some(event)) = (&sender, NackEvent::parse(&payload)) {
                    let _ = sender.nack(NackRequest {
                        frame_id: event.frame_id,
                        pts_us: 0,
                        fec_group_id: event.group_id,
                        indices: event.indices,
                    });
                }
            }
            TYPE_FEEDBACK => {
                if let Some(event) = FeedbackEvent::parse(&payload) {
                    // NVENC rate control cannot be reconfigured through the
                    // current nvenc wrapper. Keep the pacer at the session
                    // bitrate instead of letting receiver reports throttle it
                    // below the encoder's fixed output.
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
                }
            }
            _ => {}
        }
    };

    flags.stop.store(true, Ordering::Relaxed);
    if let Some(control) = capture.take() {
        control.stop();
    }
    injector.release_all();
    writer.abort();
    result
}

fn handle_control(event: ControlEvent, flags: &CaptureFlags, fps: u32, bitrate_kbps: u32) {
    match event.command {
        CONTROL_REQUEST_KEYFRAME => {
            flags.force_keyframe.store(true, Ordering::Relaxed);
        }
        CONTROL_SET_BITRATE => {
            tracing::info!(
                requested = event.value,
                current = bitrate_kbps,
                "client requested a new bitrate (NVENC reconfigure is not wired yet)"
            );
        }
        CONTROL_SET_FPS => {
            tracing::info!(
                requested = event.value,
                current = fps,
                "client requested fps (applies on next connection)"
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
) {
    let packet = protocol::hello_ack(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
    );
    let _ = tx.send(packet).await;
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}
