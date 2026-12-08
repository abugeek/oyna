//! Narrow C ABI for the macOS Swift host.
//!
//! The Swift host owns ScreenCaptureKit and VideoToolbox. This module owns the
//! bounded sender queue, OYN2 fragmentation/FEC, retransmission cache, pacing,
//! and ABR. Swift only passes encoded access units and control messages across
//! the boundary.
//!
//! The ABI is intentionally small and handle-based. Every pointer must come
//! from a matching `opv2_sender_new`; the caller must stop using a handle before
//! calling `opv2_sender_free`.

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::ffi::{CStr, c_char, c_void};
use std::net::IpAddr;
use std::ptr;
use std::slice;

use crate::abr::{AbrDecision, AbrReason, ReceiverReport};
use crate::audio::AudioFormat;
use crate::crypto::SESSION_NONCE_LEN;
use crate::nack::NackRequest;
use crate::packet::MAX_DATAGRAM_SIZE;
use crate::sender::{SenderConfig, SenderError, SenderStatsSnapshot, ThreadedSender};

const RESULT_OK: i32 = 0;
const RESULT_QUEUE_FULL: i32 = 1;
const RESULT_CLOSED: i32 = 2;
const RESULT_INVALID: i32 = -1;

/// C-visible sender counters.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Opv2SenderStats {
    /// Encoded frames fully handed to UDP.
    pub frames_sent: u64,
    /// Media and parity datagrams sent.
    pub packets_sent: u64,
    /// Header plus payload bytes sent.
    pub bytes_sent: u64,
    /// Frames dropped by the bounded queue or framing.
    pub dropped_frames: u64,
    /// Control datagrams dropped by a full queue.
    pub dropped_packets: u64,
    /// NACK response datagrams sent.
    pub retransmits: u64,
    /// UDP send errors.
    pub send_errors: u64,
}

impl From<SenderStatsSnapshot> for Opv2SenderStats {
    fn from(stats: SenderStatsSnapshot) -> Self {
        Self {
            frames_sent: stats.frames_sent,
            packets_sent: stats.packets_sent,
            bytes_sent: stats.bytes_sent,
            dropped_frames: stats.dropped_frames,
            dropped_packets: stats.dropped_packets,
            retransmits: stats.retransmits,
            send_errors: stats.send_errors,
        }
    }
}

/// C-visible ABR recommendation.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Opv2Decision {
    /// Target encoder bitrate in bits per second.
    pub target_bitrate_bps: u32,
    /// Recommended parity shard count.
    pub fec_parity_shards: u8,
    /// Non-zero when the target, parity, or resolution changed.
    pub changed: u8,
    /// 0 hold, 1 decrease, 2 increase.
    pub reason: u8,
    /// Recommended resolution as a percentage of the negotiated size
    /// (100, 75, or 50).
    pub resolution_percent: u8,
}

impl From<AbrDecision> for Opv2Decision {
    fn from(decision: AbrDecision) -> Self {
        Self {
            target_bitrate_bps: decision.target_bitrate_bps,
            fec_parity_shards: decision.fec_parity_shards,
            changed: u8::from(decision.changed),
            reason: match decision.reason {
                AbrReason::Hold => 0,
                AbrReason::Decrease => 1,
                AbrReason::Increase => 2,
            },
            resolution_percent: decision.resolution_percent,
        }
    }
}

/// Creates a sender. Returns null on invalid arguments or startup failure.
///
/// # Safety
///
/// `peer_ip` must be a valid NUL-terminated UTF-8 string for the duration of
/// the call. The returned handle must be released with [`opv2_sender_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_new(
    session_id: u32,
    peer_ip: *const c_char,
    peer_port: u16,
    bitrate_bps: u32,
    data_shards: u8,
    parity_shards: u8,
    queue_frames: u32,
) -> *mut c_void {
    // SAFETY: the caller guarantees `peer_ip` is a valid NUL-terminated UTF-8 string; `sender_config` only reads it after the null check.
    unsafe {
        let Some(config) = sender_config(
            session_id,
            peer_ip,
            peer_port,
            bitrate_bps,
            data_shards,
            parity_shards,
            queue_frames,
        ) else {
            return ptr::null_mut();
        };
        match ThreadedSender::new(config) {
            Ok(sender) => Box::into_raw(Box::new(sender)).cast::<c_void>(),
            Err(_) => ptr::null_mut(),
        }
    }
}

/// Creates a sender whose OYN2 datagrams are authenticated and encrypted with
/// the 32-byte pairing token.
///
/// # Safety
///
/// `peer_ip` must be a valid NUL-terminated UTF-8 string and `token` must point
/// to 32 readable bytes for the duration of the call. The returned handle must
/// be released with [`opv2_sender_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_new_authenticated(
    session_id: u32,
    peer_ip: *const c_char,
    peer_port: u16,
    bitrate_bps: u32,
    data_shards: u8,
    parity_shards: u8,
    queue_frames: u32,
    token: *const u8,
    token_len: usize,
) -> *mut c_void {
    // SAFETY: the caller guarantees `peer_ip` is NUL-terminated and `token` points to 32 readable bytes; `token_len` is checked before building the slice.
    unsafe {
        if token.is_null() || token_len != 32 {
            return ptr::null_mut();
        }
        let Some(config) = sender_config(
            session_id,
            peer_ip,
            peer_port,
            bitrate_bps,
            data_shards,
            parity_shards,
            queue_frames,
        ) else {
            return ptr::null_mut();
        };
        let mut key = [0u8; 32];
        key.copy_from_slice(slice::from_raw_parts(token, 32));
        match ThreadedSender::new_authenticated(config, &key) {
            Ok(sender) => Box::into_raw(Box::new(sender)).cast::<c_void>(),
            Err(_) => ptr::null_mut(),
        }
    }
}

/// Like [`opv2_sender_new_authenticated`], but the media and uplink keys also depend on
/// a 16-byte per-session `nonce` the host sends the viewer in the hello ack.
///
/// # Safety
///
/// `peer_ip` must be a valid NUL-terminated UTF-8 string, `token` must point to 32
/// readable bytes and `nonce` to 16 readable bytes for the duration of the call. The
/// returned handle must be released with [`opv2_sender_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_new_authenticated_session(
    session_id: u32,
    peer_ip: *const c_char,
    peer_port: u16,
    bitrate_bps: u32,
    data_shards: u8,
    parity_shards: u8,
    queue_frames: u32,
    token: *const u8,
    token_len: usize,
    nonce: *const u8,
    nonce_len: usize,
) -> *mut c_void {
    // SAFETY: the caller guarantees `peer_ip`, `token` and `nonce` point to the documented readable bytes; all lengths are checked before building the slices.
    unsafe {
        if token.is_null() || token_len != 32 || nonce.is_null() || nonce_len != SESSION_NONCE_LEN {
            return ptr::null_mut();
        }
        let Some(config) = sender_config(
            session_id,
            peer_ip,
            peer_port,
            bitrate_bps,
            data_shards,
            parity_shards,
            queue_frames,
        ) else {
            return ptr::null_mut();
        };
        let mut key = [0u8; 32];
        key.copy_from_slice(slice::from_raw_parts(token, 32));
        let mut session_nonce = [0u8; SESSION_NONCE_LEN];
        session_nonce.copy_from_slice(slice::from_raw_parts(nonce, SESSION_NONCE_LEN));
        match ThreadedSender::new_authenticated_session(config, &key, &session_nonce) {
            Ok(sender) => Box::into_raw(Box::new(sender)).cast::<c_void>(),
            Err(_) => ptr::null_mut(),
        }
    }
}

/// Fills `out` with a fresh random per-session nonce for the hello ack.
///
/// Returns `true` on success; `false` if `out` is null, `len` is not 16, or the system
/// random source fails.
///
/// # Safety
///
/// `out` must point to `len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_new_session_nonce(out: *mut u8, len: usize) -> bool {
    // SAFETY: the caller guarantees `out` points to 16 writable bytes; the null and length checks run before `from_raw_parts_mut`.
    unsafe {
        if out.is_null() || len != SESSION_NONCE_LEN {
            return false;
        }
        match crate::new_session_nonce() {
            Ok(nonce) => {
                slice::from_raw_parts_mut(out, SESSION_NONCE_LEN).copy_from_slice(&nonce);
                true
            }
            Err(_) => false,
        }
    }
}

unsafe fn sender_config(
    session_id: u32,
    peer_ip: *const c_char,
    peer_port: u16,
    bitrate_bps: u32,
    data_shards: u8,
    parity_shards: u8,
    queue_frames: u32,
) -> Option<SenderConfig> {
    // SAFETY: the caller guarantees `peer_ip` is a valid NUL-terminated string; `CStr::from_ptr` is only reached after the null check.
    unsafe {
        if peer_ip.is_null() || peer_port == 0 {
            return None;
        }
        let ip_text = CStr::from_ptr(peer_ip).to_str().ok()?;
        let ip = ip_text.parse::<IpAddr>().ok()?;
        Some(SenderConfig {
            session_id,
            peer: (ip, peer_port).into(),
            target_bitrate_bps: bitrate_bps,
            data_shards,
            parity_shards,
            queue_frames: usize::try_from(queue_frames).unwrap_or(8),
            max_datagram_size: MAX_DATAGRAM_SIZE,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
            delay_gradient: false,
        })
    }
}

/// Queues one encoded access unit.
///
/// Returns 0 on success, 1 when the bounded queue is full, 2 when the sender is
/// closed, and -1 for invalid arguments.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`]. `data` must point to
/// at least `len` readable bytes, or be null when `len` is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_send_frame(
    sender: *mut c_void,
    data: *const u8,
    len: usize,
    pts_us: u32,
    keyframe: u8,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is live and `data` points to `len` readable bytes (or is null when `len` is zero); the checks run before `from_raw_parts`.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        if data.is_null() && len != 0 {
            return RESULT_INVALID;
        }
        let frame = if len == 0 {
            &[]
        } else {
            slice::from_raw_parts(data, len)
        };
        match sender.send_frame(frame, pts_us, keyframe != 0) {
            Ok(_) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Queues one encoded access unit using a retained platform buffer.
///
/// The sender takes ownership of `release(context)`. It calls the callback
/// exactly once after the frame is sent, evicted, or the queue closes. On an
/// invalid argument or lost sender handle the callback is invoked before this
/// function returns.
///
/// # Safety
///
/// `data` must be readable for `len` bytes until `release(context)` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_send_frame_borrowed(
    sender: *mut c_void,
    data: *const u8,
    len: usize,
    pts_us: u32,
    keyframe: u8,
    context: *mut c_void,
    release: Option<unsafe extern "C" fn(*mut c_void)>,
) -> i32 {
    // SAFETY: the caller guarantees `data` stays readable until `release` runs and `sender` is live; only a checked `NonNull` is forwarded.
    unsafe {
        let Some(release) = release else {
            return RESULT_INVALID;
        };
        let Some(sender) = sender_ref(sender) else {
            release(context);
            return RESULT_INVALID;
        };
        let Some(data) = std::ptr::NonNull::new(data.cast_mut()) else {
            release(context);
            return RESULT_INVALID;
        };
        match sender.send_frame_borrowed(data, len, pts_us, keyframe != 0, context, release) {
            Ok(_) => RESULT_OK,
            Err(SenderError::EmptyFrame) => {
                release(context);
                RESULT_INVALID
            }
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Queues one encoded audio frame (one Opus packet).
///
/// The frame is sent on the media socket, sealed like video when the sender
/// was created with a pairing token. Returns 0 on success, 2 when the sender
/// is closed, and -1 for invalid arguments.
///
/// # Safety
///
/// `sender` must be a live handle. `data` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_send_audio(
    sender: *mut c_void,
    data: *const u8,
    len: usize,
    pts_us: u64,
    sample_rate: u32,
    channels: u8,
    frame_duration_us: u32,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is live and `data` points to `len` readable bytes; null, zero and cap checks run before `from_raw_parts`.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        if data.is_null() || len == 0 || len > crate::audio::MAX_AUDIO_FRAME_BYTES {
            return RESULT_INVALID;
        }
        let frame = slice::from_raw_parts(data, len);
        let format = AudioFormat {
            sample_rate,
            channels,
            frame_duration_us,
        };
        match sender.send_audio(frame, pts_us, format) {
            Ok(()) => RESULT_OK,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Sets how many previous audio frames each audio datagram repeats (0-3).
///
/// # Safety
///
/// `sender` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_set_audio_redundancy(sender: *mut c_void, frames: u8) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.set_audio_redundancy(frames) {
            Ok(()) => RESULT_OK,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Reads cumulative audio counters: datagrams sent and NACK repairs sent.
///
/// # Safety
///
/// `sender` must be a live handle; each output pointer must be null or
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_get_audio_stats(
    sender: *mut c_void,
    out_sent: *mut u64,
    out_retransmits: *mut u64,
) {
    // SAFETY: the caller guarantees `sender` is live and the output pointers are null or writable; every write is null-guarded.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return;
        };
        let stats = sender.stats();
        if !out_sent.is_null() {
            *out_sent = stats.audio_sent;
        }
        if !out_retransmits.is_null() {
            *out_retransmits = stats.audio_retransmits;
        }
    }
}

/// Queues a NACK request.
///
/// # Safety
///
/// `sender` must be a live handle. `indices` must point to at least `count`
/// readable bytes, or be null when `count` is zero. `count` must be at most 255.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_nack(
    sender: *mut c_void,
    frame_id: u32,
    fec_group_id: u16,
    indices: *const u8,
    count: usize,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is live and `indices` points to `count` readable bytes; count and null checks run before `from_raw_parts`.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        if count == 0 || count > 255 || indices.is_null() {
            return RESULT_INVALID;
        }
        let indices = slice::from_raw_parts(indices, count).to_vec();
        let request = NackRequest {
            frame_id,
            pts_us: 0,
            fec_group_id,
            indices,
        };
        match sender.nack(request) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Applies one receiver report with delay-gradient congestion info and writes the resulting ABR decision.
///
/// Returns 0 on success and -1 for invalid arguments.
///
/// # Safety
///
/// `sender` must be a live handle. `out_decision` must be null or point to
/// writable storage for [`Opv2Decision`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_feedback_ext(
    sender: *mut c_void,
    received_packets: u32,
    lost_packets: u32,
    nack_requests: u32,
    fec_recovered_packets: u32,
    rtt_ms: u32,
    arrival_gap_p95_ms: u32,
    decode_queue: u16,
    playout_queue: u16,
    delay_gradient_us: i32,
    out_decision: *mut Opv2Decision,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is live and `out_decision` is null or writable; `sender_ref` null-checks and the write is guarded.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        let report = ReceiverReport {
            received_packets,
            lost_packets,
            nack_requests,
            fec_recovered_packets,
            rtt_ms,
            arrival_gap_p95_ms,
            decode_queue,
            playout_queue,
            delay_gradient_us,
        };
        let Ok(decision) = sender.feedback(report) else {
            return RESULT_INVALID;
        };
        if !out_decision.is_null() {
            *out_decision = decision.into();
        }
        RESULT_OK
    }
}

/// Applies one receiver report and writes the resulting ABR decision.
///
/// Returns 0 on success and -1 for invalid arguments.
///
/// # Safety
///
/// `sender` must be a live handle. `out_decision` must be null or point to
/// writable storage for [`Opv2Decision`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_feedback(
    sender: *mut c_void,
    received_packets: u32,
    lost_packets: u32,
    nack_requests: u32,
    fec_recovered_packets: u32,
    rtt_ms: u32,
    arrival_gap_p95_ms: u32,
    decode_queue: u16,
    playout_queue: u16,
    out_decision: *mut Opv2Decision,
) -> i32 {
    // SAFETY: same contract as `opv2_sender_feedback_ext`.
    unsafe {
        opv2_sender_feedback_ext(
            sender,
            received_packets,
            lost_packets,
            nack_requests,
            fec_recovered_packets,
            rtt_ms,
            arrival_gap_p95_ms,
            decode_queue,
            playout_queue,
            0,
            out_decision,
        )
    }
}

/// Enables or disables departure-time stamping for delay-gradient congestion control.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_set_delay_gradient(sender: *mut c_void, enabled: u8) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.set_delay_gradient(enabled != 0) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Updates the pacer bitrate.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_set_bitrate(sender: *mut c_void, bitrate_bps: u32) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.set_bitrate(bitrate_bps) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Updates the upper bitrate ceiling that ABR may ramp up to.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_set_max_bitrate(
    sender: *mut c_void,
    max_bitrate_bps: u32,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.set_max_bitrate(max_bitrate_bps) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Updates the FEC parity count for subsequent frames.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_set_parity(sender: *mut c_void, parity_shards: u8) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.set_parity(parity_shards) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Copies cumulative sender counters.
///
/// # Safety
///
/// `sender` must be a live handle. `out_stats` must be null or point to writable
/// storage for [`Opv2SenderStats`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_get_stats(
    sender: *mut c_void,
    out_stats: *mut Opv2SenderStats,
) {
    // SAFETY: the caller guarantees `sender` is live and `out_stats` is null or writable; the write is null-guarded.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return;
        };
        if !out_stats.is_null() {
            *out_stats = sender.stats().into();
        }
    }
}

/// Reads the UDP uplink counters: sealed client NACKs accepted, and datagrams
/// on the sender socket that were rejected. Both stay zero for a plaintext
/// sender, which does not read its socket.
///
/// # Safety
///
/// `sender` must be a live handle. Each output pointer must be null or point to
/// a writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_uplink_stats(
    sender: *mut c_void,
    out_accepted: *mut u64,
    out_rejected: *mut u64,
) {
    // SAFETY: the caller guarantees `sender` is live and both output pointers are null or writable; every write is null-guarded.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return;
        };
        let stats = sender.stats();
        if !out_accepted.is_null() {
            *out_accepted = stats.uplink_nacks;
        }
        if !out_rejected.is_null() {
            *out_rejected = stats.uplink_rejected;
        }
    }
}

/// Returns the sender's local UDP port, or zero for an invalid handle.
///
/// # Safety
///
/// `sender` must be a live handle from [`opv2_sender_new`] or
/// [`opv2_sender_new_authenticated`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_local_port(sender: *mut c_void) -> u16 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe { sender_ref(sender).map_or(0, ThreadedSender::local_port) }
}

/// Polls one authenticated input datagram from the viewer.
///
/// Returns the byte length written to `out`, `0` when no datagram is waiting,
/// or `-1` for invalid arguments or a short buffer.
///
/// # Safety
///
/// `sender` must be a live handle and `out` must point to `out_cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_poll_input(
    sender: *mut c_void,
    out: *mut u8,
    out_cap: usize,
) -> isize {
    // SAFETY: the caller guarantees `sender` is live and `out` is writable for `out_cap` bytes.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return -1;
        };
        if out.is_null() {
            return -1;
        }
        let Some(datagram) = sender.poll_input() else {
            return 0;
        };
        if datagram.len() > out_cap {
            return -1;
        }
        ptr::copy_nonoverlapping(datagram.as_ptr(), out, datagram.len());
        isize::try_from(datagram.len()).unwrap_or(-1)
    }
}

/// Sends an acknowledgement for the highest contiguous input sequence applied.
///
/// # Safety
///
/// `sender` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_input_ack(
    sender: *mut c_void,
    highest_contiguous_seq: u32,
) -> i32 {
    // SAFETY: the caller guarantees `sender` is a live handle; `sender_ref` null-checks before dereferencing.
    unsafe {
        let Some(sender) = sender_ref(sender) else {
            return RESULT_INVALID;
        };
        match sender.input_ack(highest_contiguous_seq) {
            Ok(()) => RESULT_OK,
            Err(SenderError::QueueFull) => RESULT_QUEUE_FULL,
            Err(SenderError::Closed) => RESULT_CLOSED,
            Err(_) => RESULT_INVALID,
        }
    }
}

/// Releases a sender and joins its worker thread.
///
/// # Safety
///
/// `sender` must be a handle returned by [`opv2_sender_new`] that has not been
/// freed already. The caller must not use the handle after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_sender_free(sender: *mut c_void) {
    // SAFETY: the caller guarantees `sender` is a live handle from `opv2_sender_new` that has not been freed; `Box::from_raw` only runs after the null check.
    unsafe {
        if sender.is_null() {
            return;
        }
        drop(Box::from_raw(sender.cast::<ThreadedSender>()));
    }
}

unsafe fn sender_ref<'a>(sender: *mut c_void) -> Option<&'a ThreadedSender> {
    // SAFETY: `sender` is either null or a live `ThreadedSender`; the null check precedes the dereference.
    unsafe {
        if sender.is_null() {
            return None;
        }
        Some(&*sender.cast::<ThreadedSender>())
    }
}
