//! Client for the OrchardStream Video v1 protocol spoken by the macOS host
//! (`macos-host/`). Frames are H.264 or HEVC Annex-B access units and are
//! forwarded to the webview as a packed binary message that `StreamView.tsx`
//! feeds straight into WebCodecs.
//!
//! Wire format: see `macos-host/PROTOCOL.md`.

use std::collections::HashMap;
use std::time::Duration;

use orchardpane_transport::opv1::PacketType;
use tokio::io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

mod audio;
mod commands;
mod metrics;
mod readers;
mod session;
#[cfg(test)]
mod tests;
mod wire;

use audio::AudioHandle;
pub(crate) use commands::*;
use metrics::MetricsHandle;

const TYPE_HELLO: u8 = PacketType::Hello.wire_id();
const TYPE_ACK: u8 = PacketType::HelloAck.wire_id();
const TYPE_VIDEO: u8 = PacketType::Video.wire_id();
const TYPE_MOUSE: u8 = PacketType::Mouse.wire_id();
const TYPE_KEY: u8 = PacketType::Key.wire_id();
const TYPE_CONTROL: u8 = PacketType::Control.wire_id();
const TYPE_PING: u8 = PacketType::Ping.wire_id();
const TYPE_PONG: u8 = PacketType::Pong.wire_id();
const TYPE_NACK: u8 = PacketType::Nack.wire_id();
const TYPE_FEEDBACK: u8 = PacketType::Feedback.wire_id();
const TYPE_TIMING: u8 = PacketType::Timing.wire_id();
const TYPE_CAPABILITIES: u8 = PacketType::Capabilities.wire_id();
const TYPE_AUDIO: u8 = PacketType::Audio.wire_id();
const TYPE_CLIPBOARD: u8 = PacketType::Clipboard.wire_id();
const TYPE_NOTICE: u8 = PacketType::Notice.wire_id();
const TYPE_GAMEPAD: u8 = PacketType::Gamepad.wire_id();

const CONTROL_CAPABILITIES: u8 = 20;
const CONTROL_AUDIO: u8 = 21;
const CONTROL_CLIPBOARD_READ: u8 = 23;
const CLIPBOARD_LIMIT: usize = 65_536;
const CAPABILITIES_LIMIT: usize = 32_768;
const NOTICE_LIMIT: usize = 2_048;

const HELLO_FLAG_MATCH_REFRESH: u8 = 0x01;
const HELLO_FLAG_UDP: u8 = 0x02;

const UDP_RECEIVE_BUFFER: usize = 2_048;
const UDP_LOSS_ENV: &str = "ORCHARDSTREAM_UDP_LOSS_PERCENT";
const NACK_TICK: Duration = Duration::from_millis(2);
const FEEDBACK_TICK: Duration = Duration::from_millis(100);
const UDP_REORDER_GRACE: Duration = Duration::from_millis(12);
/// Longest silence tolerated from the peer before a session is torn down.
///
/// The client sends a `TYPE_PING` every second and every host answers with a
/// `TYPE_PONG` over the same TCP connection, so twenty seconds of complete
/// silence means the peer or the path is gone. Without this deadline a
/// half-open TCP connection (sleep, VPN flap, host crash) left the reader
/// blocked forever and the UI showing a frozen last frame.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(20);

/// Longest a single queued packet may take to reach the socket before the
/// writer gives up on the connection.
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long stream tasks may take to observe cancellation before they are
/// aborted.
const CONNECTION_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Delay before the second copy of a sealed UDP NACK. Uplink loss is bursty,
/// so each NACK goes out twice 5-10 ms apart; the host drops whichever copy
/// arrives second as a replay.
const UPLINK_RESEND_DELAY: Duration = Duration::from_millis(6);

/// Messages handed to the webview share a one-byte kind tag.
///
/// Video: `[1][flags][reserved u16][pts_us u64][annex-b bytes]`.
/// Audio: `[2][0][0][0]` followed by the OPV1 type-13 payload.
/// Clipboard: `[3][0][0][0]` followed by UTF-8.
/// Notice: `[4][0][0][0]` followed by UTF-8.
/// Capabilities: `[5][0][0][0]` followed by host-feature JSON.
/// OPV2 Opus frame: `[6][channels][0][0][pts_us u64][lost_before u32]
/// [sample_rate u32]` followed by one Opus packet, in sequence order.
const VIDEO_MESSAGE_KIND: u8 = 1;
const AUDIO_MESSAGE_KIND: u8 = 2;
const CLIPBOARD_MESSAGE_KIND: u8 = 3;
const NOTICE_MESSAGE_KIND: u8 = 4;
const CAPABILITIES_MESSAGE_KIND: u8 = 5;
const OPUS_FRAME_MESSAGE_KIND: u8 = 6;
const OPUS_FRAME_HEADER: usize = 20;

/// Control 21 values (see PROTOCOL.md "Opus audio negotiation").
const AUDIO_OFF: u32 = 0;
const AUDIO_PCM: u32 = 1;
const AUDIO_OPUS: u32 = 2;

/// Runtime-selected transport: plain TCP for legacy hosts or pinned TLS 1.3.
trait ClientStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ClientStream for T {}

type BoxedStream = Box<dyn ClientStream>;
type BoxedReadHalf = ReadHalf<BoxedStream>;
type BoxedWriteHalf = WriteHalf<BoxedStream>;

/// One open stream and every task that feeds it.
///
/// Teardown is always the same three steps — cancel, join with a timeout,
/// abort the stragglers — so it lives in [`Connection::shutdown`] instead of
/// being repeated (and forgotten) at each call site.
struct Connection {
    tx: mpsc::Sender<Vec<u8>>,
    audio: AudioHandle,
    metrics: MetricsHandle,
    /// Stops the writer, the TCP reader, the UDP reader and the clock.
    cancel: CancellationToken,
    /// Writer, reader(s) and clock, joined on teardown.
    tasks: Vec<JoinHandle<()>>,
}

impl Connection {
    async fn shutdown(mut self) {
        self.cancel.cancel();
        for mut handle in self.tasks.drain(..) {
            if tokio::time::timeout(CONNECTION_SHUTDOWN_TIMEOUT, &mut handle)
                .await
                .is_err()
            {
                tracing::warn!(
                    timeout_ms = CONNECTION_SHUTDOWN_TIMEOUT.as_millis(),
                    "Stream task ignored cancellation; aborting"
                );
                handle.abort();
            }
        }
        // Dropping `tx` after the tasks have stopped releases the writer queue.
    }
}

/// Stream id used by the full-screen OrchardStream overlay. Only this stream may
/// use the process-wide native video presenter; tiles use WebCodecs.
const DEFAULT_STREAM: &str = "default";

fn stream_key(stream_id: Option<String>) -> String {
    stream_id
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| DEFAULT_STREAM.to_string())
}

#[derive(Debug)]
struct ActiveStreamHost {
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct StreamManager {
    inner: Mutex<HashMap<String, Connection>>,
    windows_host: std::sync::Mutex<Option<ActiveStreamHost>>,
}

impl std::fmt::Debug for StreamManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamManager")
            .field(
                "windows_host_running",
                &self.windows_host.lock().is_ok_and(|g| g.is_some()),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for StreamManager {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.windows_host.lock()
            && let Some(host) = guard.take()
        {
            if let Err(error) = host.shutdown_tx.send(true) {
                tracing::debug!(%error, "windows host already stopped");
            }
            host.task.abort();
        }
    }
}
