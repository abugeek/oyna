//! Plan 16 MD2: one capture, encode and send pipeline per host display.
//!
//! Stream 0 is the session's own pipeline — the hello/ack stream, whose bytes
//! did not change. The streams in this module are the extra ones a viewer opens
//! with `streamOpen` (OYN1 type 31): each has its own [`CaptureHandle`], its own
//! OYN2 [`ThreadedSender`] (and therefore its own session id) and its own
//! per-stream key from [`StreamSecrets`]. `oyna_protocol::streams` owns the
//! bytes; this module owns the pipelines and the shared link budget.
//!
//! ## Shared link budget
//!
//! The session has one configured bitrate, not one per stream. [`split_budget`]
//! divides it: stream 0 keeps at least half unless its window is minimised, the
//! focused stream gets the rest up to what it asked for, and every background
//! stream is held at or below 30 fps and a small fixed share. When a viewer
//! closes a stream or a display disappears, the same function runs again and
//! the survivors get the room back.
//!
//! The wire carries no focus or minimise message yet (plan 10's per-stream
//! input is not built in this milestone), so the session treats the stream the
//! viewer just opened — and the display named by the existing `selectDisplay`
//! control — as focused. Minimise is modelled here, unit-tested, and never set
//! by the wire until MD3 reports it; the report says so.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use oyna_protocol::{StreamAck, StreamClose, StreamCloseReason, StreamOpen, StreamStatus};
use oyna_transport::codec::{self, ClientRequest};
use oyna_transport::{MAX_DATAGRAM_SIZE, SenderConfig, ThreadedSender};
use tokio::sync::mpsc;

use crate::backend::{CaptureConfig, CaptureHandle, DisplayInfo, DisplaySource, FrameSink};
use crate::engine::EngineConfig;
use crate::session::MediaSink;

/// Background display streams never run above this rate (plan 16).
pub(crate) const BACKGROUND_FPS_CAP: u32 = 30;
/// How often a served session asks the backend whether a streamed display is
/// still attached. The session checks this opportunistically after a packet
/// (pings arrive every second), never by cancelling a read mid-frame.
pub(crate) const DISPLAY_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Per-stream media secrets from the session's TLS exporter (plan 16 MD1).
///
/// Index 0 is stream 1. The values are secrets, so this type has no `Debug`
/// that prints them and no `Display`; a log line may say that keys exist.
#[derive(Clone, Copy)]
pub(crate) struct StreamSecrets {
    secret: [[u8; 32]; 3],
    nonce: [[u8; oyna_transport::SESSION_NONCE_LEN]; 3],
}

impl StreamSecrets {
    /// Wraps the three secrets `oyna_core::stream_session_keys` produced.
    #[must_use]
    pub(crate) const fn new(
        secret: [[u8; 32]; 3],
        nonce: [[u8; oyna_transport::SESSION_NONCE_LEN]; 3],
    ) -> Self {
        Self { secret, nonce }
    }

    /// The key and nonce for one extra stream. `None` outside 1..=3.
    pub(crate) fn get(
        &self,
        stream_id: u8,
    ) -> Option<(&[u8; 32], &[u8; oyna_transport::SESSION_NONCE_LEN])> {
        let index = usize::from(stream_id).checked_sub(1)?;
        Some((self.secret.get(index)?, self.nonce.get(index)?))
    }
}

impl fmt::Debug for StreamSecrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamSecrets")
            .finish_non_exhaustive()
    }
}

/// What one stream asked for; the budget's input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Demand {
    /// 0 is the session's own stream.
    pub stream_id: u8,
    /// Requested frame rate.
    pub fps: u32,
    /// Requested bitrate in bits per second.
    pub bitrate_bps: u32,
}

/// What the budget granted one stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Share {
    /// 0 is the session's own stream.
    pub stream_id: u8,
    /// Frame rate to run at.
    pub fps: u32,
    /// Bitrate in bits per second; always at least 1.
    pub bitrate_bps: u32,
}

/// Divides one link budget across the session's streams.
///
/// The rules, in order:
///
/// 1. A lone stream gets what it asked for (capped at the budget).
/// 2. Stream 0 keeps at least half the budget unless `stream0_minimised`.
/// 3. Every other stream gets a small base share (`budget / 4n`), capped by
///    what it asked for.
/// 4. The focused stream takes the remainder, up to its own request. Unspent
///    budget is left unspent rather than over-committed.
/// 5. Anything that is not focused runs at no more than [`BACKGROUND_FPS_CAP`].
///
/// `demands` must contain at most one entry per stream id. The result has one
/// `Share` per demand, in the same order.
#[must_use]
pub(crate) fn split_budget(
    total_bps: u32,
    demands: &[Demand],
    focus: u8,
    stream0_minimised: bool,
) -> Vec<Share> {
    let total = total_bps.max(1);
    let mut shares: Vec<Share> = demands
        .iter()
        .map(|demand| Share {
            stream_id: demand.stream_id,
            fps: if demand.stream_id == focus {
                demand.fps.max(1)
            } else {
                demand.fps.clamp(1, BACKGROUND_FPS_CAP)
            },
            bitrate_bps: 0,
        })
        .collect();

    if shares.len() == 1 {
        shares[0].bitrate_bps = demands[0].bitrate_bps.max(1).min(total);
        return shares;
    }
    let Some(count) = u32::try_from(shares.len()).ok() else {
        return shares;
    };
    let mut allocated = 0u32;

    // Stream 0's floor: half the link, or an idle trickle when minimised.
    if let Some(index) = demands.iter().position(|demand| demand.stream_id == 0) {
        let floor = if stream0_minimised {
            total / (4 * count)
        } else {
            total / 2
        };
        let value = floor.min(demands[index].bitrate_bps).max(1).min(total);
        shares[index].bitrate_bps = value;
        allocated = value;
    }

    // A base share for every extra stream, so a background window still
    // produces a usable (if reduced) picture.
    let base = (total / (4 * count)).max(1);
    for (share, demand) in shares.iter_mut().zip(demands) {
        if share.stream_id == 0 {
            continue;
        }
        let value = base
            .min(demand.bitrate_bps)
            .min(total.saturating_sub(allocated));
        share.bitrate_bps = value;
        allocated = allocated.saturating_add(value);
    }

    // The focused window gets the room that is left, up to its own request.
    if let Some(index) = demands.iter().position(|demand| demand.stream_id == focus) {
        let spare = total.saturating_sub(allocated);
        let wanted = demands[index]
            .bitrate_bps
            .saturating_sub(shares[index].bitrate_bps);
        shares[index].bitrate_bps = shares[index].bitrate_bps.saturating_add(spare.min(wanted));
    }
    shares
}

/// What [`SessionStreams::open`] answered and what stream 0 should now run at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenOutcome {
    /// The OYN1 type 32 reply.
    pub ack: StreamAck,
    /// Stream 0's new budget share, when the budget changed.
    pub stream0: Option<Share>,
}

/// One extra display stream: capture, encoder sink and sender.
struct ExtraStream {
    display_index: usize,
    /// Native size the display reported when the stream opened; a different
    /// size later means the index now names another display.
    display_width: u32,
    display_height: u32,
    demand_fps: u32,
    demand_bitrate_bps: u32,
    fps: u32,
    bitrate_bps: u32,
    session_id: u32,
    sender: Arc<ThreadedSender>,
    capture: Option<Box<dyn CaptureHandle>>,
    stop: Arc<AtomicBool>,
}

impl ExtraStream {
    fn stop_capture(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut capture) = self.capture.take() {
            capture.stop();
        }
    }
}

/// Everything one session's extra streams need from the session.
pub(crate) struct StreamContext<'a> {
    /// Host limits (`--fps`, `--bitrate`, encoder quality).
    pub config: &'a EngineConfig,
    /// Displays and their encoders.
    pub display: &'a dyn DisplaySource,
    /// The session's reliable writer, for the `streamAck` reply's queue.
    pub write_tx: &'a mpsc::Sender<Vec<u8>>,
    /// The viewer's IPv4/IPv6 address; datagrams go to `peer_ip:udp_port`.
    pub peer_ip: IpAddr,
    /// This session's per-stream exporter keys.
    pub secrets: &'a StreamSecrets,
    /// The session's media epoch, shared so every stream stamps one clock.
    pub epoch_us: Arc<AtomicU64>,
}

/// The extra display pipelines of one session.
pub(crate) struct SessionStreams {
    streams: BTreeMap<u8, ExtraStream>,
    /// Stream id the viewer is looking at; 0 by default.
    focus: u8,
    /// The display stream 0 captures, so it cannot be opened twice.
    stream0_display: usize,
    stream0_fps: u32,
    stream0_bitrate_bps: u32,
    total_bitrate_bps: u32,
    host_fps: u32,
    /// Never set from the wire in MD2; the budget rule is unit-tested and MD3
    /// reports a minimised window when it exists.
    stream0_minimised: bool,
    /// Stream 0's share from the last rebalance; `None` when no extra stream is
    /// open and stream 0 therefore has the whole link.
    last_stream0: Option<Share>,
}

impl fmt::Debug for SessionStreams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionStreams")
            .field("streams", &self.streams.keys().collect::<Vec<_>>())
            .field("focus", &self.focus)
            .field("stream0_display", &self.stream0_display)
            .field("total_bitrate_bps", &self.total_bitrate_bps)
            .finish_non_exhaustive()
    }
}

impl SessionStreams {
    pub(crate) fn mark_display(&self) -> usize {
        self.stream0_display
    }
    /// A manager for a session whose own stream runs at `stream0_fps` and
    /// `stream0_bitrate_bps`.
    #[must_use]
    pub(crate) fn new(
        stream0_display: usize,
        stream0_fps: u32,
        stream0_bitrate_bps: u32,
        host_fps: u32,
    ) -> Self {
        Self {
            streams: BTreeMap::new(),
            focus: 0,
            stream0_display,
            stream0_fps: stream0_fps.max(1),
            stream0_bitrate_bps: stream0_bitrate_bps.max(1),
            total_bitrate_bps: stream0_bitrate_bps.max(1),
            host_fps: host_fps.max(1),
            stream0_minimised: false,
            last_stream0: None,
        }
    }

    /// Whether any extra stream is running.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    /// The share stream 0 is currently held at, if extra streams exist.
    #[must_use]
    pub(crate) fn stream0_share(&self) -> Option<Share> {
        self.last_stream0
    }

    /// What one extra stream was granted, for logs and tests.
    #[must_use]
    pub(crate) fn granted(&self, stream_id: u8) -> Option<Share> {
        self.streams.get(&stream_id).map(|stream| Share {
            stream_id,
            fps: stream.fps,
            bitrate_bps: stream.bitrate_bps,
        })
    }

    /// The OYN2 session id an extra stream uses, for tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn session_id(&self, stream_id: u8) -> Option<u32> {
        self.streams.get(&stream_id).map(|stream| stream.session_id)
    }

    /// Marks stream 0's window minimised or restored. Not driven from the wire
    /// in MD2 (no focus/minimise message exists yet), so only the budget tests
    /// reach it.
    #[cfg(test)]
    pub(crate) fn set_stream0_minimised(&mut self, minimised: bool) -> Option<Share> {
        self.stream0_minimised = minimised;
        self.rebalance()
    }

    /// Opens one extra display stream.
    ///
    /// Every refusal is a `StreamAck` with a status, never a session error: one
    /// rejected display must not end the session.
    pub(crate) fn open(&mut self, open: StreamOpen, context: &StreamContext<'_>) -> OpenOutcome {
        // A stream id that is already running has no free slot.
        if self.streams.contains_key(&open.stream_id) {
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::Busy),
                stream0: None,
            };
        }
        let Ok(displays) = context.display.displays() else {
            tracing::warn!(
                stream = open.stream_id,
                "cannot enumerate displays; refusing a stream instead of guessing"
            );
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::BadRequest),
                stream0: None,
            };
        };
        let Some(display) = displays
            .iter()
            .find(|display| open.display_id == u32::try_from(display.index).unwrap_or(u32::MAX))
        else {
            tracing::warn!(
                stream = open.stream_id,
                display_id = open.display_id,
                displays = displays.len(),
                "stream asks for a display this host does not have"
            );
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::NoDisplay),
                stream0: None,
            };
        };
        let display_index = display.index;
        let display_width = display.width & !1;
        let display_height = display.height & !1;
        // One pipeline per display: stream 0's display, or a display another
        // extra stream already captures, has no free slot.
        if display_index == self.stream0_display
            || self
                .streams
                .values()
                .any(|stream| stream.display_index == display_index)
        {
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::Busy),
                stream0: None,
            };
        }
        if open.udp_port == 0 {
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::BadRequest),
                stream0: None,
            };
        }
        let host_codecs = context.display.codecs();
        let Some(chosen) = codec::select(
            ClientRequest {
                desired_wire: 0,
                mask: Some(open.codec_mask),
            },
            host_codecs,
        ) else {
            tracing::warn!(
                stream = open.stream_id,
                mask = open.codec_mask,
                host = %host_codecs.txt_list(),
                "stream asks for a codec this host cannot encode"
            );
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::BadRequest),
                stream0: None,
            };
        };
        let codec = chosen.wire_id();
        // Same fit as the hello: never upscale, always even, the display's shape.
        let (width, height) = crate::control::fit_size(
            display_width,
            display_height,
            u32::from(open.width).max(320),
            u32::from(open.height).max(180),
        );
        let demand_fps = u32::from(open.fps.max(1)).min(self.host_fps).clamp(1, 240);
        let demand_bitrate_bps = open
            .bitrate_kbps
            .max(1_000)
            .min(context.config.bitrate_kbps.max(1_000))
            .saturating_mul(1_000);
        let Some((secret, nonce)) = context.secrets.get(open.stream_id) else {
            tracing::warn!(stream = open.stream_id, "no per-stream key; refusing");
            return OpenOutcome {
                ack: refusal(open.stream_id, StreamStatus::BadRequest),
                stream0: None,
            };
        };
        let session_id = next_session_id();
        let sender_config = SenderConfig {
            session_id,
            peer: std::net::SocketAddr::new(context.peer_ip, open.udp_port),
            target_bitrate_bps: demand_bitrate_bps,
            data_shards: 10,
            parity_shards: if codec == codec::WIRE_H264 { 2 } else { 4 },
            queue_frames: 4,
            max_datagram_size: MAX_DATAGRAM_SIZE,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
            delay_gradient: false,
        };
        let sender = match ThreadedSender::new_authenticated_session(sender_config, secret, nonce) {
            Ok(sender) => Arc::new(sender),
            Err(error) => {
                tracing::warn!(
                    stream = open.stream_id,
                    %error,
                    "could not start the stream's OYN2 sender"
                );
                return OpenOutcome {
                    ack: refusal(open.stream_id, StreamStatus::BadRequest),
                    stream0: None,
                };
            }
        };
        let force_keyframe = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        // Deliberately never armed: an OYN1 timing packet carries no stream id,
        // so an extra stream's samples would be read as stream 0's. MD3 adds a
        // per-stream metrics path; until then the stream's `MediaPathStats` are
        // its own on the viewer side.
        let sink: Arc<dyn FrameSink> = Arc::new(MediaSink::new(
            Some(Arc::clone(&sender)),
            context.write_tx.clone(),
            codec,
            Arc::clone(&force_keyframe),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            // An extra stream is not the session's input target, so it never
            // tags frames (plan 14 M7).
            Arc::new(crate::input_tag::InputTag::new()),
        ));
        self.streams.insert(
            open.stream_id,
            ExtraStream {
                display_index,
                display_width,
                display_height,
                demand_fps,
                demand_bitrate_bps,
                // Filled by the rebalance below; a stream is never opened
                // before the budget has been recomputed.
                fps: demand_fps.min(BACKGROUND_FPS_CAP),
                bitrate_bps: 0,
                session_id,
                sender,
                capture: None,
                stop: Arc::clone(&stop),
            },
        );
        // A window the viewer just opened is the one the person is looking at.
        self.focus = open.stream_id;
        let stream0 = self.rebalance();
        let share = self.granted(open.stream_id).unwrap_or(Share {
            stream_id: open.stream_id,
            fps: demand_fps.min(BACKGROUND_FPS_CAP),
            bitrate_bps: demand_bitrate_bps.min(self.total_bitrate_bps),
        });
        let capture_config = CaptureConfig {
            display_index,
            display_width,
            display_height,
            width,
            height,
            fps: share.fps,
            bitrate_bps: share.bitrate_bps.max(1_000),
            codec,
            encode_quality: context.config.encode_quality,
            epoch_us: Arc::clone(&context.epoch_us),
            stop,
            force_keyframe,
            motion_frames: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };
        match context.display.open(capture_config, sink) {
            Ok(handle) => {
                if let Some(stream) = self.streams.get_mut(&open.stream_id) {
                    stream.capture = Some(handle);
                }
                tracing::info!(
                    stream = open.stream_id,
                    session_id,
                    display_index,
                    width,
                    height,
                    fps = share.fps,
                    bitrate_bps = share.bitrate_bps,
                    codec,
                    "display stream opened"
                );
                OpenOutcome {
                    ack: StreamAck {
                        stream_id: open.stream_id,
                        status: StreamStatus::Ok as u8,
                        codec,
                        width: u16::try_from(width).unwrap_or(0),
                        height: u16::try_from(height).unwrap_or(0),
                        opv2_session_id: session_id,
                    },
                    stream0,
                }
            }
            Err(error) => {
                tracing::error!(
                    stream = open.stream_id,
                    display_index,
                    %error,
                    "display stream capture failed to start"
                );
                if let Some(mut stream) = self.streams.remove(&open.stream_id) {
                    stream.stop_capture();
                }
                if self.focus == open.stream_id {
                    self.focus = 0;
                }
                let stream0 = self.rebalance();
                OpenOutcome {
                    ack: refusal(open.stream_id, StreamStatus::BadRequest),
                    stream0,
                }
            }
        }
    }

    /// Closes one extra stream at the viewer's request.
    pub(crate) fn close(&mut self, stream_id: u8) -> Option<Share> {
        let mut stream = self.streams.remove(&stream_id)?;
        stream.stop_capture();
        if self.focus == stream_id {
            self.focus = 0;
        }
        tracing::info!(
            stream = stream_id,
            session_id = stream.session_id,
            "display stream closed by the viewer"
        );
        self.rebalance()
    }

    /// Ends every stream whose display is no longer attached.
    ///
    /// A display is "gone" when its index no longer resolves or now reports a
    /// different native size. Indices are positional (the same convention as
    /// `--monitor`), so a re-plug that renumbers displays is treated as gone
    /// rather than silently capturing another display's pixels.
    pub(crate) fn expire(&mut self, displays: &[DisplayInfo]) -> (Vec<StreamClose>, Option<Share>) {
        let mut gone = Vec::new();
        for (stream_id, stream) in &self.streams {
            let still_there = displays.iter().any(|display| {
                display.index == stream.display_index
                    && display.width & !1 == stream.display_width
                    && display.height & !1 == stream.display_height
            });
            if !still_there {
                gone.push(*stream_id);
            }
        }
        if gone.is_empty() {
            return (Vec::new(), None);
        }
        let mut closes = Vec::with_capacity(gone.len());
        for stream_id in gone {
            if let Some(mut stream) = self.streams.remove(&stream_id) {
                stream.stop_capture();
                if self.focus == stream_id {
                    self.focus = 0;
                }
                tracing::info!(
                    stream = stream_id,
                    session_id = stream.session_id,
                    display = stream.display_index,
                    "display stream ended: the display went away"
                );
                closes.push(StreamClose {
                    stream_id,
                    reason: StreamCloseReason::Gone as u8,
                });
            }
        }
        let stream0 = self.rebalance();
        (closes, stream0)
    }

    /// Points the budget at the stream showing `display_id` (the existing
    /// `selectDisplay` control), or back at stream 0 when no stream shows it.
    pub(crate) fn focus_display(&mut self, display_id: u32) -> Option<Share> {
        let requested = usize::try_from(display_id).ok();
        let next = requested.and_then(|index| {
            self.streams
                .iter()
                .find(|(_, stream)| stream.display_index == index)
                .map(|(stream_id, _)| *stream_id)
        });
        self.focus = next.unwrap_or(0);
        self.rebalance()
    }

    /// Stops every extra pipeline at session teardown.
    pub(crate) fn stop_all(&mut self) {
        for stream in self.streams.values_mut() {
            stream.stop_capture();
        }
        self.streams.clear();
        self.last_stream0 = None;
    }

    /// Recomputes the split and latches it on every running stream.
    ///
    /// Returns stream 0's share when extra streams exist; `None` means stream 0
    /// has the whole link again.
    fn rebalance(&mut self) -> Option<Share> {
        if self.streams.is_empty() {
            self.last_stream0 = None;
            return None;
        }
        let mut demands = Vec::with_capacity(self.streams.len() + 1);
        demands.push(Demand {
            stream_id: 0,
            fps: self.stream0_fps,
            bitrate_bps: self.stream0_bitrate_bps,
        });
        for (stream_id, stream) in &self.streams {
            demands.push(Demand {
                stream_id: *stream_id,
                fps: stream.demand_fps,
                bitrate_bps: stream.demand_bitrate_bps,
            });
        }
        let shares = split_budget(
            self.total_bitrate_bps,
            &demands,
            self.focus,
            self.stream0_minimised,
        );
        let mut stream0 = None;
        for share in shares {
            if share.stream_id == 0 {
                stream0 = Some(share);
                continue;
            }
            let Some(stream) = self.streams.get_mut(&share.stream_id) else {
                continue;
            };
            if stream.bitrate_bps != share.bitrate_bps {
                stream.bitrate_bps = share.bitrate_bps;
                if let Err(error) = stream.sender.set_bitrate(share.bitrate_bps) {
                    tracing::warn!(stream = share.stream_id, %error, "could not latch the stream bitrate");
                }
                if let Some(capture) = stream.capture.as_deref_mut() {
                    capture.set_bitrate_bps(share.bitrate_bps);
                }
            }
            if stream.fps != share.fps {
                stream.fps = share.fps;
                if let Some(capture) = stream.capture.as_deref_mut() {
                    capture.set_fps(share.fps);
                }
            }
        }
        self.last_stream0 = stream0;
        stream0
    }
}

/// A status-only `streamAck`.
fn refusal(stream_id: u8, status: StreamStatus) -> StreamAck {
    StreamAck {
        stream_id,
        status: status as u8,
        codec: 0,
        width: 0,
        height: 0,
        opv2_session_id: 0,
    }
}

/// An `OpenOutcome` that refuses a stream and leaves the budget alone.
///
/// Used for requests the session refuses before the manager sees them: a
/// malformed payload, a session without `multiDisplay`, and a watch-only
/// viewer. The stream id is echoed so the refusal names the stream.
#[must_use]
pub(crate) fn refused(stream_id: u8) -> OpenOutcome {
    OpenOutcome {
        ack: refusal(stream_id, StreamStatus::BadRequest),
        stream0: None,
    }
}

/// A random OYN2 session id for one extra stream.
///
/// The id is not a secret (the payload is sealed by the per-stream key), but
/// two streams of one session must not share it, and a stale datagram from an
/// earlier stream must not be reassembled into a new one. A random base makes
/// that collision improbable without keeping a process-wide counter.
fn next_session_id() -> u32 {
    let base = oyna_transport::crypto::random_counter_base();
    let low = u32::try_from(base & u64::from(u32::MAX)).unwrap_or(0);
    low | 1
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn demand(stream_id: u8, fps: u32, kbps: u32) -> Demand {
        Demand {
            stream_id,
            fps,
            bitrate_bps: kbps * 1_000,
        }
    }

    #[test]
    fn one_stream_gets_what_it_asked_for() {
        let shares = split_budget(12_000_000, &[demand(0, 60, 8_000)], 0, false);
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].bitrate_bps, 8_000_000);
        assert_eq!(shares[0].fps, 60);
    }

    #[test]
    fn three_streams_keep_stream_zero_at_half_and_background_at_thirty() {
        let demands = [
            demand(0, 60, 12_000),
            demand(1, 60, 8_000),
            demand(2, 60, 8_000),
        ];
        // The second display has focus: stream 0 keeps its half, the focused
        // stream takes the rest of the room, the third gets the small base.
        let shares = split_budget(12_000_000, &demands, 1, false);
        let share = |id: u8| {
            shares
                .iter()
                .find(|share| share.stream_id == id)
                .copied()
                .unwrap()
        };
        assert!(
            share(0).bitrate_bps >= 6_000_000,
            "stream 0 keeps at least half"
        );
        assert_eq!(share(0).bitrate_bps, 6_000_000);
        assert_eq!(share(1).bitrate_bps, 5_000_000, "focus takes the remainder");
        assert_eq!(share(2).bitrate_bps, 1_000_000, "background base share");
        assert_eq!(share(1).fps, 60, "the focused window runs at its rate");
        assert!(share(2).fps <= BACKGROUND_FPS_CAP);
        let total: u32 = shares.iter().map(|share| share.bitrate_bps).sum();
        assert_eq!(total, 12_000_000, "never over-commits the link");
    }

    #[test]
    fn a_focused_stream_zero_takes_the_room_and_background_keeps_its_share() {
        let demands = [
            demand(0, 60, 12_000),
            demand(1, 60, 8_000),
            demand(2, 60, 8_000),
        ];
        let shares = split_budget(12_000_000, &demands, 0, false);
        let share = |id: u8| {
            shares
                .iter()
                .find(|share| share.stream_id == id)
                .copied()
                .unwrap()
        };
        assert_eq!(share(0).bitrate_bps, 10_000_000);
        assert_eq!(share(0).fps, 60);
        assert_eq!(share(1).bitrate_bps, 1_000_000);
        assert_eq!(share(1).fps, 30);
        assert!(share(0).bitrate_bps >= 6_000_000);
    }

    #[test]
    fn a_minimised_stream_zero_drops_below_half() {
        let demands = [demand(0, 60, 12_000), demand(1, 60, 12_000)];
        let shares = split_budget(12_000_000, &demands, 1, true);
        let share = |id: u8| {
            shares
                .iter()
                .find(|share| share.stream_id == id)
                .copied()
                .unwrap()
        };
        assert!(
            share(0).bitrate_bps < 6_000_000,
            "no half floor when minimised"
        );
        assert_eq!(share(0).bitrate_bps, 1_500_000, "idle share: budget / 4n");
        assert_eq!(
            share(1).bitrate_bps,
            10_500_000,
            "the focused stream gets the room"
        );
    }

    #[test]
    fn a_request_below_the_floor_does_not_reserve_the_floor() {
        let demands = [demand(0, 30, 1_000), demand(1, 60, 8_000)];
        let shares = split_budget(12_000_000, &demands, 1, false);
        let total: u32 = shares.iter().map(|share| share.bitrate_bps).sum();
        assert!(
            shares[0].bitrate_bps <= 1_000_000,
            "stream 0 asked for less"
        );
        assert!(total <= 12_000_000);
    }
}
