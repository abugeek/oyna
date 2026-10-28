//! High-Performance RFB 3.8 Server Engine
//!
//! Provides TCP listener hosting, VNC challenge-response / PIN authentication,
//! multi-client frame broadcasting with continuous updates and ZRLE/Raw rectangle encoding.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, broadcast, mpsc};

use crate::limits::{DEFAULT_IDLE_TIMEOUT, HANDSHAKE_TIMEOUT};
use crate::{OrchardWireControl, RfbError};

mod encoders;
mod frame;
mod handshake;
mod messages;
mod session;
#[cfg(test)]
mod tests;

pub use encoders::{
    build_server_cut_text, encode_orchard_xor_rect, encode_raw_rect, encode_raw_rect_with_format,
    encode_zrle_rect, encode_zrle_rect_stream,
};
use frame::FrameView;
pub use frame::{ServerFrame, ServerRect, SharedServerFrame};
use session::handle_client_session;

/// Authentication configuration for the RFB host server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostAuthMode {
    None,
    Pin(String),
    Password(String),
}

/// Host server configuration options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub bind_addr: String,
    pub port: u16,
    pub auth_mode: HostAuthMode,
    pub name: String,
    pub width: u16,
    pub height: u16,
    #[serde(default)]
    pub default_view_only: bool,
}

/// Events emitted by connected RFB guest viewers.
#[derive(Debug, Clone)]
pub enum GuestEvent {
    ClientConnected {
        guest_id: String,
        addr: String,
    },
    ClientDisconnected {
        guest_id: String,
    },
    Pointer {
        guest_id: String,
        button_mask: u8,
        x: u16,
        y: u16,
    },
    Key {
        guest_id: String,
        down: bool,
        keysym: u32,
    },
    Clipboard {
        guest_id: String,
        text: String,
    },
    QualityModeChanged {
        guest_id: String,
        mode: String,
    },
    FileChunk {
        guest_id: String,
        transfer_id: u32,
        file_name: String,
        offset: u64,
        total_bytes: u64,
        data: Vec<u8>,
        is_last: bool,
    },
    SwitchDisplay {
        guest_id: String,
        display_id: u32,
    },
}

/// Active guest session details.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestInfo {
    pub id: String,
    pub addr: String,
    pub connected_at_secs: u64,
    pub view_only: bool,
}

/// Handle to a running RFB Host Server.
#[derive(Debug)]
pub struct HostServerHandle {
    pub bound_port: u16,
    pub guests: Arc<Mutex<HashMap<String, GuestInfo>>>,
    pub guest_kickers: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    pub clipboard_tx: broadcast::Sender<String>,
    pub control_tx: broadcast::Sender<OrchardWireControl>,
    pub audio_tx: broadcast::Sender<crate::AudioPacket>,
    pub latest_display_list: Arc<std::sync::RwLock<Option<OrchardWireControl>>>,
    shutdown_notify: Arc<Notify>,
}

impl HostServerHandle {
    /// Stop the server and close all guest sessions.
    pub fn stop(&self) {
        self.shutdown_notify.notify_waiters();
    }

    /// Kicks an active guest by ID and immediately triggers disconnection of their TCP socket.
    pub async fn kick_guest(&self, guest_id: &str) {
        self.guests.lock().await.remove(guest_id);
        if let Some(kick_notify) = self.guest_kickers.lock().await.remove(guest_id) {
            kick_notify.notify_waiters();
        }
    }

    pub fn broadcast_clipboard(&self, text: String) {
        if let Err(error) = self.clipboard_tx.send(text) {
            tracing::debug!(?error, "clipboard_tx.send failed");
        }
    }

    pub fn broadcast_control(&self, msg: OrchardWireControl) {
        if matches!(msg, OrchardWireControl::DisplayList { .. })
            && let Ok(mut guard) = self.latest_display_list.write()
        {
            *guard = Some(msg.clone());
        }
        if let Err(error) = self.control_tx.send(msg) {
            tracing::debug!(?error, "control_tx.send failed");
        }
    }

    pub fn broadcast_audio(&self, pkt: crate::AudioPacket) {
        if let Err(error) = self.audio_tx.send(pkt) {
            tracing::debug!(?error, "audio_tx.send failed");
        }
    }
}

static GUEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

/// Starts the RFB 3.8 host server listening for incoming VNC/Apple connections.
pub async fn start_rfb_server(
    config: HostConfig,
    frame_tx: broadcast::Sender<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_with_timeouts(
        config,
        frame_tx,
        guest_event_tx,
        HANDSHAKE_TIMEOUT,
        Some(DEFAULT_IDLE_TIMEOUT),
    )
    .await
}

/// Starts the RFB host server with explicit session deadlines.
///
/// `idle_timeout` closes a guest that sends no message for that long; pass
/// `None` to leave the session open indefinitely. The handshake timeout covers
/// the version, security and `ServerInit` exchange.
pub async fn start_rfb_server_with_timeouts(
    config: HostConfig,
    frame_tx: broadcast::Sender<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_impl(
        config,
        frame_tx,
        guest_event_tx,
        handshake_timeout,
        idle_timeout,
    )
    .await
}

/// Starts the RFB host server with shared (zero-copy per viewer) frames.
///
/// The broadcast channel clones a `SharedServerFrame` per guest, but that clone
/// only increments the pixel buffer's `Arc` reference count.
pub async fn start_rfb_server_shared(
    config: HostConfig,
    frame_tx: broadcast::Sender<SharedServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_shared_with_timeouts(
        config,
        frame_tx,
        guest_event_tx,
        HANDSHAKE_TIMEOUT,
        Some(DEFAULT_IDLE_TIMEOUT),
    )
    .await
}

/// Shared-frame variant of [`start_rfb_server_with_timeouts`].
pub async fn start_rfb_server_shared_with_timeouts(
    config: HostConfig,
    frame_tx: broadcast::Sender<SharedServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_impl(
        config,
        frame_tx,
        guest_event_tx,
        handshake_timeout,
        idle_timeout,
    )
    .await
}

async fn start_rfb_server_impl<F: FrameView>(
    config: HostConfig,
    frame_tx: broadcast::Sender<F>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    let mut bound_listener = None;
    let mut final_port = config.port;

    // Try target port and up to 10 fallback ports
    for p in config.port..=config.port + 10 {
        let addr = format!("{}:{}", config.bind_addr, p);
        if let Ok(listener) = TcpListener::bind(&addr).await {
            final_port = listener.local_addr().map_or(p, |a| a.port());
            tracing::info!(port = final_port, "RFB Host Server bound successfully");
            bound_listener = Some(listener);
            break;
        }
    }

    let listener = bound_listener.ok_or_else(|| {
        RfbError::Io(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            format!(
                "Failed to bind RFB server on ports {}-{}",
                config.port,
                config.port + 10
            ),
        ))
    })?;

    let shutdown_notify = Arc::new(Notify::new());
    let guests = Arc::new(Mutex::new(HashMap::new()));
    let guest_kickers = Arc::new(Mutex::new(HashMap::new()));
    let (clipboard_tx, _) = broadcast::channel::<String>(32);
    let (control_tx, _) = broadcast::channel::<OrchardWireControl>(32);
    let (audio_tx, _) = broadcast::channel::<crate::AudioPacket>(64);
    let latest_display_list = Arc::new(std::sync::RwLock::new(None));

    let handle = Arc::new(HostServerHandle {
        bound_port: final_port,
        guests: Arc::clone(&guests),
        guest_kickers: Arc::clone(&guest_kickers),
        clipboard_tx: clipboard_tx.clone(),
        control_tx: control_tx.clone(),
        audio_tx: audio_tx.clone(),
        latest_display_list: Arc::clone(&latest_display_list),
        shutdown_notify: Arc::clone(&shutdown_notify),
    });

    let config_arc = Arc::new(config);
    let shutdown_rx = Arc::clone(&shutdown_notify);
    let guests_arc = Arc::clone(&guests);
    let guest_kickers_arc = Arc::clone(&guest_kickers);
    let latest_display_list_server = Arc::clone(&latest_display_list);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shutdown_rx.notified() => {
                    tracing::info!("RFB Host Server shutting down");
                    break;
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, addr)) => {
                            let gid = format!("guest-{}", GUEST_COUNTER.fetch_add(1, Ordering::SeqCst));
                            tracing::info!(%gid, %addr, "Accepted incoming RFB client connection");

                            let cfg = Arc::clone(&config_arc);
                            let ev_tx = guest_event_tx.clone();
                            let f_rx = frame_tx.subscribe();
                            let clip_rx = clipboard_tx.subscribe();
                            let control_rx = control_tx.subscribe();
                            let audio_rx = audio_tx.subscribe();
                            let session_guests_map = Arc::clone(&guests_arc);
                            let session_kickers_map = Arc::clone(&guest_kickers_arc);
                            let session_guest_id = gid.clone();
                            let session_guest_addr = addr.to_string();
                            let kick_notify = Arc::new(Notify::new());
                            guest_kickers_arc.lock().await.insert(gid.clone(), Arc::clone(&kick_notify));
                            let shutdown_for_session = Arc::clone(&shutdown_rx);
                            let session_latest_display_list = Arc::clone(&latest_display_list_server);

                            tokio::spawn(async move {
                                if let Err(err) = handle_client_session(
                                    stream,
                                    &session_guest_id,
                                    cfg,
                                    f_rx,
                                    clip_rx,
                                    control_rx,
                                    audio_rx,
                                    ev_tx.clone(),
                                    Arc::clone(&session_guests_map),
                                    kick_notify,
                                    shutdown_for_session,
                                    session_latest_display_list,
                                    handshake_timeout,
                                    idle_timeout,
                                ).await {
                                    tracing::warn!(guest_id = %session_guest_id, "RFB guest session ended: {err}");
                                }

                                session_kickers_map.lock().await.remove(&session_guest_id);
                                session_guests_map.lock().await.remove(&session_guest_id);
                                if let Err(error) = ev_tx.send(GuestEvent::ClientDisconnected { guest_id: session_guest_id }).await {
                                    tracing::debug!(?error, "ev_tx.send failed");
                                }
                            });

                            let now_secs = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs();

                            guests_arc.lock().await.insert(
                                gid.clone(),
                                GuestInfo {
                                    id: gid.clone(),
                                    addr: session_guest_addr.clone(),
                                    connected_at_secs: now_secs,
                                    view_only: config_arc.default_view_only,
                                },
                            );

                            if let Err(error) = guest_event_tx.send(GuestEvent::ClientConnected {
                                guest_id: gid,
                                addr: session_guest_addr,
                            }).await {
                                tracing::debug!(?error, "guest_event_tx.send failed");
                            }
                        }
                        Err(err) => {
                            tracing::warn!("RFB accept error: {err}");
                            tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    });

    Ok(handle)
}

/// Hidden entry point for the `rfb_server_messages` fuzz target: runs one
/// complete server session over an arbitrary in-memory stream.
#[doc(hidden)]
pub async fn run_client_session_for_fuzz<S>(
    stream: S,
    config: HostConfig,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (frame_tx, frame_rx) = broadcast::channel::<ServerFrame>(1);
    let (clipboard_tx, clip_rx) = broadcast::channel::<String>(1);
    let (control_tx, control_rx) = broadcast::channel::<OrchardWireControl>(1);
    let (audio_tx, audio_rx) = broadcast::channel::<crate::AudioPacket>(1);
    let (ev_tx, _events) = mpsc::channel(4);

    let guest_id = "fuzz-guest".to_string();
    let guests = Arc::new(Mutex::new(HashMap::new()));
    guests.lock().await.insert(
        guest_id.clone(),
        GuestInfo {
            id: guest_id.clone(),
            addr: "fuzz".to_string(),
            connected_at_secs: 0,
            view_only: config.default_view_only,
        },
    );
    let kick_notify = Arc::new(Notify::new());
    let shutdown_notify = Arc::new(Notify::new());
    let latest_display_list = Arc::new(std::sync::RwLock::new(None));

    // Keep every broadcast sender alive for the whole session: `recv()` would
    // otherwise report `Closed` immediately and end the writer task.
    let _keepalive = (frame_tx, clipboard_tx, control_tx, audio_tx);

    handle_client_session(
        stream,
        &guest_id,
        Arc::new(config),
        frame_rx,
        clip_rx,
        control_rx,
        audio_rx,
        ev_tx,
        guests,
        kick_notify,
        shutdown_notify,
        latest_display_list,
        handshake_timeout,
        idle_timeout,
    )
    .await
}
