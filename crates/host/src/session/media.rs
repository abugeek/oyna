//! Media sink, OYN1 frame reader, and session key/trust descriptors.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use oyna_device::{ApprovalHub, DeviceRuntime};
use oyna_protocol::{self as protocol, HEADER_SIZE};
use oyna_transport::ThreadedSender;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;

use crate::backend::{EncodedFrame, FrameSink};
use crate::parameter_sets::{ParameterSetCache, ensure_parameter_sets};
use crate::streams::StreamSecrets;

/// The media keys one session may derive from.
///
/// `token` is the pairing token (or the TLS-exporter secret for a device
/// session); `nonce` is the per-session nonce that replaces the host-generated
/// one, when the handshake already fixed it. Both stay `None` on a plain
/// connection, whose OYN2 media is unsealed.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MediaKeys<'a> {
    pub(crate) token: Option<&'a [u8; 32]>,
    pub(crate) nonce: Option<&'a [u8; oyna_transport::SESSION_NONCE_LEN]>,
    /// Per-stream exporter keys for extra display streams (plan 16 MD2).
    /// `None` for a connection without a TLS exporter (plain TCP, the legacy
    /// pinned channel) and for any session whose host does not serve extra
    /// streams: such a session never sees `multiDisplay`.
    pub(crate) streams: Option<&'a StreamSecrets>,
}

/// A trusted-device session and the store to sync signed records with.
pub(crate) struct TrustSync {
    pub(crate) runtime: Arc<DeviceRuntime>,
    pub(crate) peer_key: [u8; 32],
    pub(crate) approvals: Option<Arc<ApprovalHub>>,
    pub(crate) is_mine: bool,
    pub(crate) ask_each_time: bool,
}

/// Read exactly one OYN1 frame from a stream.
///
/// The header is validated before the payload is allocated, so a corrupt
/// length field cannot make the host reserve 4 GiB.
pub(crate) async fn read_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_SIZE];
    reader.read_exact(&mut header).await?;
    let header = protocol::decode_header(&header)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let length = header
        .payload_len_usize()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    if header.raw_type == protocol::TYPE_LISTEN && (length != 1 || header.flags != 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid listen greeting",
        ));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    Ok((header.raw_type, payload))
}

/// Encodes one session's video, timing samples and the parameter sets viewers
/// need to decode it.
pub(crate) struct MediaSink {
    sender: Option<Arc<ThreadedSender>>,
    write_tx: mpsc::Sender<Vec<u8>>,
    last_timing_us: AtomicU64,
    /// Set once the ACK has been queued, before native capture starts.
    armed_at: std::sync::OnceLock<Instant>,
    first_keyframe: std::sync::Once,
    /// Retains a permit if the IDR arrives before capability discovery ends.
    pub(super) tcp_picture_ready: tokio::sync::Notify,
    codec: u8,
    /// Shared with the capture backend through
    /// [`CaptureConfig::force_keyframe`]. A sender-side frame drop leaves a
    /// hole in the reference chain; ask the encoder for an IDR on the next
    /// frame so every codec recovers, even when AV1 hides the damage from the
    /// decoder.
    force_keyframe: Arc<AtomicBool>,
    /// Sender drops already repaired by a keyframe.
    last_dropped_frames: AtomicU64,
    /// Host timestamp (µs) of the last drop-triggered keyframe request, used to
    /// rate-limit IDR recovery so a congested pacer never enters an IDR storm.
    last_drop_keyframe_us: AtomicU64,
    /// Per session: concurrent viewers can run at different sizes, so their
    /// SPS/PPS/VPS and sequence headers must never be shared.
    parameter_sets: Mutex<ParameterSetCache>,
    /// Host-clock timestamp of the newest encoded frame, for the still-screen
    /// refinement pass (plan 07 M2).
    last_encoded_us: Arc<AtomicU64>,
    /// Paused state: when true, video frames are suppressed (Phase 2 D5).
    paused: Arc<AtomicBool>,
    /// Fallback state: when true, video frames are sent over TLS TCP instead of UDP (Phase 2 D7).
    fallback_tcp: Arc<AtomicBool>,
    /// Cached initial keyframe produced while encoder was warming during pre-connect (Phase 2 D8).
    warm_keyframe: Mutex<Option<(Vec<u8>, u32, u64)>>,
    /// A thumbnail was asked for before any warm keyframe existed: send the
    /// next one as soon as it is encoded, while staying paused.
    thumbnail_pending: AtomicBool,
    /// Which thumbnail requests this session answers.
    thumbnail_gate: Mutex<crate::thumbnail::ThumbnailGate>,
    /// The highest input sequence applied, stamped on every frame so the viewer
    /// can measure input-to-photon (Phase 3 plan 14 M7).
    input_tag: Arc<crate::input_tag::InputTag>,
}

impl MediaSink {
    // The session's shared flags are handed over individually because each is
    // also held by the capture or writer task; bundling them would mean
    // threading a struct through those too.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is a distinct session-scoped handle"
    )]
    pub(crate) fn new(
        sender: Option<Arc<ThreadedSender>>,
        write_tx: mpsc::Sender<Vec<u8>>,
        codec: u8,
        force_keyframe: Arc<AtomicBool>,
        last_encoded_us: Arc<AtomicU64>,
        paused: Arc<AtomicBool>,
        fallback_tcp: Arc<AtomicBool>,
        input_tag: Arc<crate::input_tag::InputTag>,
    ) -> Self {
        Self {
            sender,
            write_tx,
            last_timing_us: AtomicU64::new(0),
            armed_at: std::sync::OnceLock::new(),
            first_keyframe: std::sync::Once::new(),
            tcp_picture_ready: tokio::sync::Notify::new(),
            codec,
            force_keyframe,
            last_dropped_frames: AtomicU64::new(0),
            last_drop_keyframe_us: AtomicU64::new(0),
            parameter_sets: Mutex::new(HashMap::new()),
            last_encoded_us,
            paused,
            fallback_tcp,
            warm_keyframe: Mutex::new(None),
            thumbnail_pending: AtomicBool::new(false),
            thumbnail_gate: Mutex::new(crate::thumbnail::ThumbnailGate::new()),
            input_tag,
        }
    }

    /// Opens the timing gate. Call only once the ACK is queued ahead of every
    /// timing and video packet.
    pub(crate) fn arm(&self) {
        self.armed_at.get_or_init(Instant::now);
    }

    /// Switches this session's video stream from OYN2 UDP to TLS TCP (Phase 2 D7).
    pub(crate) fn enable_tcp_fallback(&self) {
        self.fallback_tcp.store(true, Ordering::Relaxed);
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    /// Answers `CONTROL_THUMBNAIL`: sends one keyframe without unpausing.
    /// Returns whether the request was answered (now or with the next
    /// keyframe); false when the gate refused it.
    pub(crate) fn send_thumbnail(&self, preconnected: bool, allowed: bool) -> bool {
        let admitted = self
            .thumbnail_gate
            .lock()
            .is_ok_and(|mut gate| gate.admit(Instant::now(), preconnected, allowed));
        if !admitted {
            return false;
        }
        if !self.send_warm_keyframe_copy() {
            self.thumbnail_pending.store(true, Ordering::Release);
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
        true
    }

    /// Sends the cached warm keyframe and keeps it, so a later activation
    /// still starts from it.
    fn send_warm_keyframe_copy(&self) -> bool {
        let warm = self.warm_keyframe.lock().ok().and_then(|g| g.clone());
        let Some((data, pts_u32, pts_us)) = warm else {
            return false;
        };
        self.send_keyframe(&data, pts_u32, pts_us);
        true
    }

    fn send_keyframe(&self, data: &[u8], pts_u32: u32, pts_us: u64) {
        let use_udp = self.sender.is_some() && !self.fallback_tcp.load(Ordering::Relaxed);
        if use_udp {
            if let Some(sender) = &self.sender
                && let Err(error) = sender.send_frame(data, pts_u32, true)
            {
                tracing::debug!(?error, "failed to send a thumbnail keyframe over UDP");
            }
        } else if let Err(error) = self
            .write_tx
            .try_send(protocol::video_packet(pts_us, true, data))
        {
            tracing::debug!(?error, "failed to send a thumbnail keyframe over TCP");
        }
    }

    /// Flushes the warm keyframe encoded during pre-connect (Phase 2 D8).
    pub(crate) fn flush_warm_keyframe(&self) -> bool {
        let warm = self.warm_keyframe.lock().ok().and_then(|mut g| g.take());
        let Some((data, pts_u32, pts_us)) = warm else {
            return false;
        };
        let use_udp = self.sender.is_some() && !self.fallback_tcp.load(Ordering::Relaxed);
        if use_udp {
            if let Some(sender) = &self.sender
                && let Err(error) = sender.send_frame(&data, pts_u32, true)
            {
                tracing::debug!(?error, "failed to send flushed warm keyframe over UDP");
            }
        } else if let Err(error) = self
            .write_tx
            .try_send(protocol::video_packet(pts_us, true, &data))
        {
            tracing::debug!(?error, "failed to send flushed warm keyframe over TCP");
        }
        true
    }

    /// Asks for an IDR while a sender-side drop has not been repaired by one.
    ///
    /// Call after queueing the frame. After a drop the queue refuses everything
    /// but a keyframe, which repairs every drop counted up to then. Until one is encoded the
    /// drop stays outstanding: one inside the rate limit is retried when the
    /// limit expires, not forgotten. A watch-only viewer cannot ask for a
    /// keyframe itself, so a forgotten drop froze its picture.
    fn note_sender_drops(&self, now_us: u64, keyframe: bool) {
        const MIN_DROP_KEYFRAME_INTERVAL_US: u64 = 250_000;
        let Some(sender) = &self.sender else {
            return;
        };
        let dropped = sender.stats().dropped_frames;
        if keyframe {
            self.last_dropped_frames.store(dropped, Ordering::Relaxed);
        } else if dropped > self.last_dropped_frames.load(Ordering::Relaxed) {
            let last = self.last_drop_keyframe_us.load(Ordering::Relaxed);
            if last == 0 || now_us.saturating_sub(last) >= MIN_DROP_KEYFRAME_INTERVAL_US {
                self.last_drop_keyframe_us.store(now_us, Ordering::Relaxed);
                self.force_keyframe.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl FrameSink for MediaSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        if frame.keyframe
            && !frame.data.is_empty()
            && let Some(start) = self.armed_at.get()
        {
            self.first_keyframe.call_once(|| {
                tracing::info!(
                    capture_to_keyframe_us = start.elapsed().as_micros() as u64,
                    paused = self.paused.load(Ordering::Relaxed),
                    codec = self.codec,
                    "oyna_host_startup"
                );
            });
        }
        if self.paused.load(Ordering::Relaxed) {
            // Keep encoder warm during pre-connect (Phase 2 D8).
            if frame.keyframe {
                let augmented = ensure_parameter_sets(
                    &self.parameter_sets,
                    frame.data,
                    frame.keyframe,
                    self.codec,
                );
                let data = augmented.as_deref().unwrap_or(frame.data);
                let pts_u32 = (frame.pts_us & u64::from(u32::MAX)) as u32;
                if self.thumbnail_pending.swap(false, Ordering::AcqRel) {
                    self.send_keyframe(data, pts_u32, frame.pts_us);
                }
                if let Ok(mut guard) = self.warm_keyframe.lock() {
                    *guard = Some((data.to_vec(), pts_u32, frame.pts_us));
                }
            }
            return;
        }
        self.last_encoded_us
            .store(frame.send_host_us, Ordering::Relaxed);
        let augmented =
            ensure_parameter_sets(&self.parameter_sets, frame.data, frame.keyframe, self.codec);
        let data = augmented.as_deref().unwrap_or(frame.data);
        let pts_u32 = (frame.pts_us & u64::from(u32::MAX)) as u32;
        let use_udp = self.sender.is_some() && !self.fallback_tcp.load(Ordering::Relaxed);
        if use_udp {
            if let Some(sender) = &self.sender {
                if let Err(error) =
                    sender.send_frame_tagged(data, pts_u32, frame.keyframe, self.input_tag.get())
                {
                    tracing::debug!(?error, "OYN2 sender queue rejected a frame");
                }
                self.note_sender_drops(frame.send_host_us, frame.keyframe);
            }
        } else if let Err(error) =
            self.write_tx
                .try_send(protocol::video_packet(frame.pts_us, frame.keyframe, data))
        {
            // A slow capability probe or socket can exhaust this bounded
            // queue. Repair any missing references with a fresh keyframe.
            self.force_keyframe.store(true, Ordering::Relaxed);
            tracing::debug!(?error, "TCP video queue rejected a frame");
        } else if frame.keyframe && !data.is_empty() {
            self.tcp_picture_ready.notify_one();
        }

        if self.armed_at.get().is_none() {
            return;
        }
        let last = self.last_timing_us.load(Ordering::Relaxed);
        if (last == 0 || frame.send_host_us.saturating_sub(last) >= 500_000)
            && self
                .last_timing_us
                .compare_exchange(
                    last,
                    frame.send_host_us,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
        {
            let encode_us = u32::try_from(frame.send_host_us.saturating_sub(frame.capture_host_us))
                .unwrap_or(u32::MAX);
            if let Err(error) = self.write_tx.try_send(protocol::timing_packet(
                pts_u32,
                frame.capture_host_us,
                frame.send_host_us,
                encode_us,
            )) {
                tracing::debug!(?error, "write_tx.try_send failed");
            }
        }
    }
}
