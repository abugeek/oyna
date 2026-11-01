//! One session's tasks, and the handle a shell drives it with.
//!
//! A session is four tasks on the caller's tokio runtime:
//!
//! ```text
//! SessionHandle ─► queue ─► writer ─► socket
//!                            clock  ─► ping every second
//!              socket ─► reader ─► SessionSink (video/audio/text/capabilities)
//!                      └─► udp    ─► OYN2 reassembly, NACK, feedback
//! ```
//!
//! The handle is the only thing the shell has to hold. Dropping it closes the
//! session. Every task ends when the close signal flips, so a wedged host
//! cannot keep the process alive; `on_closed` is emitted exactly once, by the
//! reader that noticed, after which the handle reports itself closed.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oyna_device::DeviceRuntime;
use oyna_protocol::{
    CONTROL_AUDIO, CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES, CONTROL_REQUEST_KEYFRAME,
    CONTROL_SELECT_DISPLAY, CONTROL_SET_BITRATE, ControlEvent, TYPE_CLIPBOARD, packet, ping_packet,
};
use oyna_transport::Receiver;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::audio::{AudioNegotiation, UdpAudio};
use crate::error::ViewerError;
use crate::files::{FileLink, FileSendOptions, FileTransfer, FileTransferListener, Outgoing};
use crate::input::{PointerEvent, key_packet};
use crate::metrics::{ClientClock, StreamMetrics, StreamMetricsSnapshot};
use crate::sink::{CloseReason, HostFeatures, HostFiles, MediaTransport, SessionSink, StreamInfo};

/// How many outgoing packets may wait for the socket before input is dropped.
const WRITE_QUEUE: usize = 64;
/// How often the clock task pings the host.
const PING_INTERVAL: Duration = Duration::from_secs(1);

/// The control stream of a session, before it is split into tasks.
pub(crate) trait LinkStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> LinkStream for T {}

pub(crate) type BoxedStream = Box<dyn LinkStream>;
pub(crate) type BoxedReadHalf = ReadHalf<BoxedStream>;
pub(crate) type BoxedWriteHalf = WriteHalf<BoxedStream>;

/// An OYN2 receiver and the socket its datagrams arrive on.
pub(crate) struct UdpSession {
    pub(crate) socket: UdpSocket,
    pub(crate) receiver: Receiver,
    /// The host sender's address when it accepts sealed uplink NACKs.
    pub(crate) uplink_target: Option<SocketAddr>,
}

/// A negotiated session that has not started its tasks yet.
pub(crate) struct OpenedSession {
    pub(crate) info: StreamInfo,
    pub(crate) read_half: BoxedReadHalf,
    pub(crate) write_half: BoxedWriteHalf,
    pub(crate) udp: Option<UdpSession>,
    pub(crate) device: Option<Arc<DeviceRuntime>>,
    /// The host's device key for a trusted session, which a `wake` capability
    /// is stored against.
    pub(crate) host_key: Option<[u8; 32]>,
}

/// State shared by every task and the handle.
pub(crate) struct SessionShared {
    pub(crate) tx: mpsc::Sender<Vec<u8>>,
    /// File data has its own queue so the writer can keep input ahead of it
    /// (plan 06 section C, "Fairness on the single TCP connection").
    file_tx: mpsc::Sender<Vec<u8>>,
    pub(crate) clock: ClientClock,
    metrics: Mutex<StreamMetrics>,
    audio: Mutex<AudioNegotiation>,
    close: watch::Sender<bool>,
    /// Why the UDP task stopped, when it stopped before the reader did.
    udp_failure: Mutex<Option<CloseReason>>,
    info: StreamInfo,
    device: Option<Arc<DeviceRuntime>>,
    host_key: Option<[u8; 32]>,
    /// The last capabilities document, for the file sender's limits.
    features: Mutex<Option<HostFeatures>>,
    /// The session's one file transfer at a time.
    file_link: FileLink,
    /// Transfer ids for this session, starting at one.
    transfers: AtomicU32,
}

impl SessionShared {
    pub(crate) fn metrics(&self) -> MutexGuard<'_, StreamMetrics> {
        self.metrics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn audio(&self) -> MutexGuard<'_, AudioNegotiation> {
        self.audio.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue one prepared OYN1 frame. A full queue drops it: input must never
    /// block the UI thread, and a stale move is worthless.
    pub(crate) fn enqueue(&self, packet: Vec<u8>) {
        if let Err(error) = self.tx.try_send(packet) {
            tracing::debug!(?error, "outgoing packet dropped");
        }
    }

    /// The control queue, for the file sender's offer.
    pub(crate) fn control_queue(&self) -> &mpsc::Sender<Vec<u8>> {
        &self.tx
    }

    /// The low-priority queue file data travels on.
    pub(crate) fn file_queue(&self) -> &mpsc::Sender<Vec<u8>> {
        &self.file_tx
    }

    pub(crate) fn file_link(&self) -> &FileLink {
        &self.file_link
    }

    /// A receiver that flips to `true` when the session closes.
    pub(crate) fn watch_close(&self) -> watch::Receiver<bool> {
        self.close.subscribe()
    }

    /// The last capabilities document, if one arrived.
    pub(crate) fn features(&self) -> Option<HostFeatures> {
        self.features
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Remembers the host's capabilities for the file sender.
    pub(crate) fn note_features(&self, features: &HostFeatures) {
        *self.features.lock().unwrap_or_else(PoisonError::into_inner) = Some(features.clone());
    }

    /// The next transfer id for this session.
    pub(crate) fn next_transfer_id(&self) -> u32 {
        let id = self.transfers.fetch_add(1, Ordering::Relaxed);
        if id == 0 { 1 } else { id }
    }

    pub(crate) fn send_control(&self, command: u8, value: u32) {
        self.enqueue(ControlEvent { command, value }.packet());
    }

    pub(crate) fn request_keyframe(&self) {
        self.send_control(CONTROL_REQUEST_KEYFRAME, 0);
    }

    /// Record the host's Opus offer and renegotiate when the choice changes.
    pub(crate) fn note_host_opus(&self, host_opus: bool) {
        let pending = self.audio().note_host_opus(host_opus);
        if let Some(value) = pending {
            self.send_control(CONTROL_AUDIO, value);
        }
    }

    pub(crate) fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub(crate) const fn media(&self) -> MediaTransport {
        self.info.media
    }

    pub(crate) fn device(&self) -> Option<&Arc<DeviceRuntime>> {
        self.device.as_ref()
    }

    pub(crate) fn host_key(&self) -> Option<&[u8; 32]> {
        self.host_key.as_ref()
    }

    pub(crate) fn is_closed(&self) -> bool {
        *self.close.borrow()
    }

    pub(crate) fn close(&self) {
        self.close.send_replace(true);
    }

    /// Record why the UDP task stopped, then close the session.
    pub(crate) fn fail(&self, reason: CloseReason) {
        *self
            .udp_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(reason);
        self.close();
    }

    fn take_udp_failure(&self) -> Option<CloseReason> {
        self.udp_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// The shell's control over one running session.
///
/// Cheap to hold and to call: every method either locks a short mutex or tries
/// to push a packet into a bounded queue. Dropping the handle closes the
/// session, so a shell does not have to remember.
pub struct SessionHandle {
    shared: Arc<SessionShared>,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionHandle")
            .field("info", &self.shared.info)
            .field("closed", &self.shared.is_closed())
            .finish_non_exhaustive()
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl SessionHandle {
    /// What `helloAck` agreed to.
    #[must_use]
    pub fn info(&self) -> &StreamInfo {
        self.shared.info()
    }

    /// Link statistics at this moment.
    #[must_use]
    pub fn metrics(&self) -> StreamMetricsSnapshot {
        self.shared.metrics().snapshot()
    }

    /// Send a pointer event. Coordinates are in [`StreamInfo::input_size`].
    pub fn send_pointer(&self, event: PointerEvent) {
        if !self.shared.is_closed() {
            self.shared.enqueue(event.packet());
        }
    }

    /// Send a key press or release with an X11 keysym.
    pub fn send_key(&self, down: bool, keysym: u32) {
        if !self.shared.is_closed() {
            self.shared.enqueue(key_packet(down, keysym));
        }
    }

    /// Replace the host's clipboard.
    ///
    /// # Errors
    ///
    /// `InvalidRequest` when `text` is larger than the wire limit; the host
    /// would reject it, so the viewer refuses first and says why.
    pub fn send_clipboard(&self, text: &str) -> Result<(), ViewerError> {
        if text.len() > oyna_protocol::CLIPBOARD_LIMIT {
            return Err(ViewerError::InvalidRequest {
                detail: format!(
                    "clipboard is {} bytes; the host accepts at most {}",
                    text.len(),
                    oyna_protocol::CLIPBOARD_LIMIT
                ),
            });
        }
        if !self.shared.is_closed() {
            self.shared
                .enqueue(packet(TYPE_CLIPBOARD, 0, text.as_bytes()));
        }
        Ok(())
    }

    /// Ask the host to send its clipboard.
    pub fn request_clipboard(&self) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_CLIPBOARD_READ, 0);
        }
    }

    /// Turn host audio on or off, choosing Opus when this viewer decodes it and
    /// the host offered it.
    pub fn set_audio(&self, enabled: bool, opus: bool) {
        let pending = self.shared.audio().set(enabled, opus);
        if let Some(value) = pending {
            tracing::info!(value, "host audio control");
            self.shared.send_control(CONTROL_AUDIO, value);
        }
    }

    /// Ask the host for a new bitrate ceiling in kbps.
    pub fn set_bitrate(&self, bitrate_kbps: u32) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_SET_BITRATE, bitrate_kbps);
        }
    }

    /// Ask the host to switch display.
    pub fn select_display(&self, display_id: u32) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_SELECT_DISPLAY, display_id);
        }
    }

    /// Ask for an IDR without changing anything else. A presenter calls this
    /// after a decoder reset.
    pub fn request_keyframe(&self) {
        if !self.shared.is_closed() {
            self.shared.request_keyframe();
        }
    }

    /// The host's file-transfer limits, or `None` when this viewer may not send
    /// files (the host advertises `files` only for a device it trusts with
    /// them).
    ///
    /// A WinUI drop target reads this to show a copy cursor only when it can
    /// work, and "This Mac can't receive files" otherwise (plan 06 M5).
    #[must_use]
    pub fn files_capability(&self) -> Option<HostFiles> {
        self.shared
            .features()
            .and_then(|features| features.files)
            .filter(HostFiles::is_usable)
    }

    /// Send one or more files to the host.
    ///
    /// Every path is validated before anything is offered: a missing file, a
    /// directory, a symbolic link, a name the host cannot use, or an offer over
    /// the host's limits is refused here with a typed
    /// [`ViewerError::FileTransfer`], and no byte of the transfer reaches the
    /// wire. The transfer then runs on the session, and `listener` hears its
    /// progress and its outcome. [`FileTransfer::cancel`] stops it and the host
    /// deletes its partial file.
    ///
    /// Must be called from a tokio runtime context (the same runtime the
    /// session runs on), like the rest of this handle.
    ///
    /// # Errors
    ///
    /// [`ViewerError::FileTransfer`] when the host does not take files from
    /// this device, when a transfer is already running, when a path is unsafe
    /// or unreadable, or when the offer is over the host's limits.
    pub fn send_files<P>(
        &self,
        paths: impl IntoIterator<Item = P>,
        listener: Arc<dyn FileTransferListener>,
    ) -> Result<FileTransfer, ViewerError>
    where
        P: AsRef<Path>,
    {
        self.send_files_with(paths, listener, FileSendOptions::default())
    }

    /// [`SessionHandle::send_files`] with explicit options.
    ///
    /// # Errors
    ///
    /// The same as [`SessionHandle::send_files`].
    pub fn send_files_with<P>(
        &self,
        paths: impl IntoIterator<Item = P>,
        listener: Arc<dyn FileTransferListener>,
        options: FileSendOptions,
    ) -> Result<FileTransfer, ViewerError>
    where
        P: AsRef<Path>,
    {
        crate::files::begin(&self.shared, paths, listener, options)
    }

    /// Ask the host to resend its capabilities document.
    pub fn request_capabilities(&self) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_REQUEST_CAPABILITIES, 0);
        }
    }

    /// Stop the session. `on_closed(CloseReason::Closed)` follows.
    pub fn close(&self) {
        self.shared.close();
    }

    /// Whether the session has stopped.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }
}

/// Starts the session's tasks and hands the shell its handle.
pub(crate) fn start(opened: OpenedSession, sink: Arc<dyn SessionSink>) -> SessionHandle {
    let OpenedSession {
        info,
        read_half,
        write_half,
        udp,
        device,
        host_key,
    } = opened;
    let (tx, rx) = mpsc::channel(WRITE_QUEUE);
    let (file_tx, file_rx) = mpsc::channel(crate::files::FILE_QUEUE);
    let (close, close_rx) = watch::channel(false);
    let shared = Arc::new(SessionShared {
        tx,
        file_tx,
        clock: ClientClock::new(),
        metrics: Mutex::new(StreamMetrics::default()),
        audio: Mutex::new(AudioNegotiation::default()),
        close,
        udp_failure: Mutex::new(None),
        info,
        device,
        host_key,
        features: Mutex::new(None),
        file_link: FileLink::default(),
        transfers: AtomicU32::new(1),
    });

    // The shell learns the geometry before any frame callback runs.
    sink.on_info(&info);

    tokio::spawn(writer_task(rx, file_rx, write_half, close_rx.clone()));
    tokio::spawn(clock_task(Arc::clone(&shared), close_rx.clone()));
    tokio::spawn(reader_task(
        Arc::clone(&shared),
        Arc::clone(&sink),
        close_rx.clone(),
        read_half,
    ));
    if let Some(udp) = udp {
        tokio::spawn(udp_task(Arc::clone(&shared), sink, close_rx, udp));
    }

    // The Mac host sends capabilities only on request while the Windows host
    // also sends them unprompted; asking once makes both behave the same and is
    // what the Tauri client does after every connect.
    shared.send_control(CONTROL_REQUEST_CAPABILITIES, 0);

    SessionHandle { shared }
}

async fn writer_task(
    mut rx: mpsc::Receiver<Vec<u8>>,
    mut files: mpsc::Receiver<Vec<u8>>,
    mut write_half: BoxedWriteHalf,
    mut close: watch::Receiver<bool>,
) {
    loop {
        if *close.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    break;
                }
            }
            next = crate::files::next_outgoing(&mut rx, &mut files) => {
                let Some(Outgoing::Control(frame) | Outgoing::File(frame)) = next else { break };
                if write_half.write_all(&frame).await.is_err() {
                    // The reader sees the same broken socket and reports it.
                    break;
                }
            }
        }
    }
}

async fn clock_task(shared: Arc<SessionShared>, mut close: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(PING_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        if *close.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    break;
                }
            }
            _ = tick.tick() => {
                let ping = ping_packet(shared.clock.now_us());
                if let Err(error) = shared.tx.try_send(ping) {
                    tracing::debug!(?error, "ping dropped");
                }
            }
        }
    }
}

async fn reader_task(
    shared: Arc<SessionShared>,
    sink: Arc<dyn SessionSink>,
    close: watch::Receiver<bool>,
    read_half: BoxedReadHalf,
) {
    let reason =
        crate::tcp_reader::run(read_half, Arc::clone(&shared), Arc::clone(&sink), close).await;
    // A close that came from the UDP task carries that task's reason, so the
    // shell hears about the real failure rather than a bare "closed".
    let reason = match reason {
        CloseReason::Closed => shared.take_udp_failure().unwrap_or(CloseReason::Closed),
        other => other,
    };
    tracing::info!(%reason, "session closed");
    shared.close();
    sink.on_closed(&reason);
}

async fn udp_task(
    shared: Arc<SessionShared>,
    sink: Arc<dyn SessionSink>,
    close: watch::Receiver<bool>,
    udp: UdpSession,
) {
    let reason = crate::udp_reader::run(udp, Arc::clone(&shared), Arc::clone(&sink), close).await;
    tracing::info!(%reason, "OYN2 receiver stopped");
    if !matches!(reason, CloseReason::Closed) {
        shared.fail(reason);
    }
}

/// Audio fragments delivered to the sink from one batch of released frames.
pub(crate) fn emit_audio(sink: &dyn SessionSink, audio: &mut UdpAudio, now: std::time::Instant) {
    let sample_rate = audio.sample_rate();
    let channels = audio.channels();
    for released in audio.release(now) {
        sink.on_audio(crate::sink::AudioPacket {
            pts_us: released.frame.pts_us,
            sample_rate,
            channels,
            encoding: oyna_protocol::AudioEncoding::Opus,
            samples_per_frame: 0,
            data: &released.frame.data,
            lost_before: released.lost_before,
        });
    }
}
