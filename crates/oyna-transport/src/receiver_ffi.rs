//! C adapter for the existing FEC/reordering receiver. Handles are confined to
//! the caller's decoder actor. Returned frame storage lives until the next pop.
#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use crate::{
    AudioJitter, CompletedFrame, FrameReorderer, NackPolicy, Receiver, ReleasedAudio,
    ReorderOutput, encode_feedback, encode_nack,
};
use std::{
    collections::VecDeque,
    ffi::c_void,
    slice,
    time::{Duration, Instant},
};

/// In-flight incomplete frames. At 60 fps a repair that takes 100 ms spans six
/// frames; the old limit of four evicted the frame being repaired.
const MAX_INCOMPLETE_FRAMES: usize = 32;
/// Completed frames waiting for the platform decoder before the backlog is
/// treated as a stall.
const MAX_READY_FRAMES: usize = 16;
/// Lower bound between keyframe requests. A request already in flight will
/// produce an IDR; asking again before it can arrive only queues more of the
/// largest, most loss-prone frames.
const MIN_KEYFRAME_INTERVAL: Duration = Duration::from_millis(250);
/// Released audio frames waiting for the platform decoder (2 s of 20 ms).
const MAX_READY_AUDIO: usize = 100;

struct ReceiverHandle {
    receiver: Receiver,
    reorderer: FrameReorderer,
    frames: VecDeque<CompletedFrame>,
    current: Option<CompletedFrame>,
    controls: VecDeque<Vec<u8>>,
    current_control: Option<Vec<u8>>,
    keyframe: bool,
    last_keyframe_request: Option<Instant>,
    audio: AudioJitter,
    audio_ready: VecDeque<AudioOutput>,
    current_audio: Option<AudioOutput>,
    /// One frame's duration, once the viewer knows the stream's rate. The NACK
    /// window is capped to it at 120 fps and above (Phase 3 plan 02 M2).
    frame_interval: Option<Duration>,
}

/// A released audio frame plus the format of the datagram that carried it.
struct AudioOutput {
    released: ReleasedAudio,
    sample_rate: u32,
    channels: u8,
    encoding: u8,
}

impl ReceiverHandle {
    fn new(receiver: Receiver) -> Self {
        Self {
            receiver,
            reorderer: FrameReorderer::with_grace(reorder_grace(None)),
            frames: VecDeque::new(),
            current: None,
            controls: VecDeque::new(),
            current_control: None,
            keyframe: false,
            last_keyframe_request: None,
            audio: AudioJitter::default(),
            audio_ready: VecDeque::new(),
            current_audio: None,
            frame_interval: None,
        }
    }

    /// Moves received audio datagrams through the jitter buffer.
    fn pump_audio(&mut self, now: Instant) {
        let mut format = None;
        while let Some(datagram) = self.receiver.take_audio() {
            format = Some((datagram.sample_rate, datagram.channels, datagram.encoding));
            self.audio.push(&datagram.frames, now);
        }
        let (sample_rate, channels, encoding) = format
            .or_else(|| {
                self.audio_ready
                    .back()
                    .map(|last| (last.sample_rate, last.channels, last.encoding))
            })
            .unwrap_or((48_000, 2, crate::AUDIO_ENCODING_OPUS));
        for released in self.audio.pop(now) {
            if self.audio_ready.len() == MAX_READY_AUDIO {
                self.audio_ready.pop_front();
            }
            self.audio_ready.push_back(AudioOutput {
                released,
                sample_rate,
                channels,
                encoding,
            });
        }
    }

    fn push_ready_frames(&mut self, output: ReorderOutput) {
        self.keyframe |= output.needs_keyframe;
        if output.frames.iter().any(|frame| frame.keyframe) {
            // A fresh IDR answers any request still waiting to be sent.
            self.keyframe = false;
        }
        self.frames.extend(output.frames);
        if self.frames.len() > MAX_READY_FRAMES {
            self.frames.clear();
            self.reorderer.await_keyframe();
            self.keyframe = true;
        }
    }
}

/// How long a missing frame may hold back its successors.
///
/// It must cover detection plus at least two NACK round trips, otherwise a
/// repair that is already on its way is thrown away and replaced by a full
/// keyframe request. The previous fixed 12 ms was shorter than a single
/// round trip on a busy 2.4 GHz link.
fn reorder_grace(rtt: Option<Duration>) -> Duration {
    let rtt = rtt.unwrap_or(Duration::from_millis(20));
    (rtt * 3 + Duration::from_millis(35))
        .clamp(Duration::from_millis(60), Duration::from_millis(150))
}

#[repr(C)]
#[derive(Debug, Default)]
pub struct Opv2ReceivedFrame {
    pub data: *const u8,
    pub len: usize,
    pub pts_us: u32,
    pub frame_id: u32,
    pub keyframe: u8,
}

/// One audio frame in sequence order. `data` is valid until the next
/// [`opv2_receiver_pop_audio`] call on the same handle.
#[repr(C)]
#[derive(Debug)]
pub struct Opv2ReceivedAudio {
    pub data: *const u8,
    pub len: usize,
    pub pts_us: u64,
    pub sequence: u32,
    /// Frames declared lost immediately before this one.
    pub lost_before: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub encoding: u8,
}

impl Default for Opv2ReceivedAudio {
    fn default() -> Self {
        Self {
            data: std::ptr::null(),
            len: 0,
            pts_us: 0,
            sequence: 0,
            lost_before: 0,
            sample_rate: 0,
            channels: 0,
            encoding: 0,
        }
    }
}

/// Cumulative audio counters, see [`crate::AudioJitterStats`].
#[repr(C)]
#[derive(Debug, Default)]
pub struct Opv2AudioStats {
    pub received: u64,
    pub duplicates: u64,
    pub late: u64,
    pub recovered: u64,
    pub lost: u64,
    pub nacks: u64,
    pub malformed: u64,
}

#[unsafe(no_mangle)]
pub extern "C" fn opv2_receiver_new(session_id: u32) -> *mut c_void {
    Box::into_raw(Box::new(ReceiverHandle::new(Receiver::with_limits(
        session_id,
        MAX_INCOMPLETE_FRAMES,
        16 * 1024 * 1024,
    ))))
    .cast()
}

/// Creates a receiver that only accepts authenticated OYN2 datagrams.
///
/// # Safety
///
/// `token` must point to `token_len` readable bytes; exactly 32 bytes are
/// required. The returned handle must be freed with [`opv2_receiver_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_new_authenticated(
    session_id: u32,
    token: *const u8,
    token_len: usize,
) -> *mut c_void {
    if token.is_null() || token_len != 32 {
        return std::ptr::null_mut();
    }
    // SAFETY: The caller supplies 32 readable bytes.
    let bytes = unsafe { slice::from_raw_parts(token, 32) };
    let mut key = [0u8; 32];
    key.copy_from_slice(bytes);
    let Ok(receiver) =
        Receiver::with_limits_and_token(session_id, MAX_INCOMPLETE_FRAMES, 16 * 1024 * 1024, &key)
    else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(ReceiverHandle::new(receiver))).cast()
}

/// Creates a receiver for a session whose media key comes from the pairing token and
/// the host's 16-byte per-session nonce (hello-ack flag `SESSION_KEYS`).
///
/// # Safety
///
/// `token` must point to 32 readable bytes and `nonce` to 16. The returned handle must be
/// freed with [`opv2_receiver_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_new_authenticated_session(
    session_id: u32,
    token: *const u8,
    token_len: usize,
    nonce: *const u8,
    nonce_len: usize,
) -> *mut c_void {
    if token.is_null()
        || token_len != 32
        || nonce.is_null()
        || nonce_len != crate::SESSION_NONCE_LEN
    {
        return std::ptr::null_mut();
    }
    let mut key = [0u8; 32];
    // SAFETY: The caller supplies 32 readable bytes at `token` (checked non-null above).
    key.copy_from_slice(unsafe { slice::from_raw_parts(token, 32) });
    let mut session_nonce = [0u8; crate::SESSION_NONCE_LEN];
    // SAFETY: The caller supplies 16 readable bytes at `nonce` (checked non-null above).
    session_nonce
        .copy_from_slice(unsafe { slice::from_raw_parts(nonce, crate::SESSION_NONCE_LEN) });
    let Ok(receiver) = Receiver::with_limits_and_session_keys(
        session_id,
        MAX_INCOMPLETE_FRAMES,
        16 * 1024 * 1024,
        &key,
        &session_nonce,
    ) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(ReceiverHandle::new(receiver))).cast()
}

/// # Safety
/// Handle must be live, exclusively accessed, and bytes must name len readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_ingest(
    handle: *mut c_void,
    bytes: *const u8,
    len: usize,
) -> i32 {
    if handle.is_null() || bytes.is_null() || len > crate::MAX_DATAGRAM_SIZE {
        return -1;
    }
    // SAFETY: The caller supplies a live exclusive handle and a readable datagram.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    // SAFETY: The caller guarantees the byte range above.
    let data = unsafe { slice::from_raw_parts(bytes, len) };
    let now = Instant::now();
    let result = receiver.receiver.ingest_datagram(data, now);
    receiver.pump_audio(now);
    match result {
        Ok(Some(frame)) => {
            let output = receiver.reorderer.push(frame, now);
            receiver.push_ready_frames(output);
            0
        }
        Ok(None) => 0,
        Err(_) => -1,
    }
}

/// Returns a bitmask of ready output queues (`1` = video ready, `2` = audio ready)
/// so JNI callers can skip redundant `pop`/`popAudio` crossings on intermediate
/// fragments (~93% of UDP datagrams).
///
/// # Safety
/// Handle must be live and exclusively accessed.
#[cfg(feature = "android-jni")]
pub(crate) unsafe fn opv2_receiver_ready_flags(handle: *mut c_void) -> i32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: Caller supplies a live exclusive handle.
    let receiver = unsafe { &*handle.cast::<ReceiverHandle>() };
    let video = i32::from(!receiver.frames.is_empty());
    let audio = i32::from(!receiver.audio_ready.is_empty()) << 1;
    video | audio
}

/// # Safety
/// Handle must be live and exclusively accessed; out must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_pop(
    handle: *mut c_void,
    out: *mut Opv2ReceivedFrame,
) -> i32 {
    if handle.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle and writable output pointer.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    receiver.current = receiver.frames.pop_front();
    let Some(frame) = &receiver.current else {
        return 0;
    };
    // SAFETY: out was validated above; frame storage belongs to this handle.
    unsafe {
        *out = Opv2ReceivedFrame {
            data: frame.data.as_ptr(),
            len: frame.data.len(),
            pts_us: frame.pts_us,
            frame_id: frame.frame_id,
            keyframe: u8::from(frame.keyframe),
        };
    }
    1
}

/// Pops the next audio frame in sequence order. Returns 1 with a frame, 0
/// when none is ready, -1 for invalid arguments.
///
/// # Safety
/// Handle must be live and exclusively accessed; out must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_pop_audio(
    handle: *mut c_void,
    out: *mut Opv2ReceivedAudio,
) -> i32 {
    if handle.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle and writable output pointer.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    receiver.current_audio = receiver.audio_ready.pop_front();
    let Some(audio) = &receiver.current_audio else {
        return 0;
    };
    let frame = &audio.released.frame;
    // SAFETY: out was validated above; frame storage belongs to this handle.
    unsafe {
        *out = Opv2ReceivedAudio {
            data: frame.data.as_ptr(),
            len: frame.data.len(),
            pts_us: frame.pts_us,
            sequence: frame.sequence,
            lost_before: audio.released.lost_before,
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            encoding: audio.encoding,
        };
    }
    1
}

/// Copies the cumulative audio counters.
///
/// # Safety
/// Handle must be live and exclusively accessed; out must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_audio_stats(
    handle: *mut c_void,
    out: *mut Opv2AudioStats,
) -> i32 {
    if handle.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &*handle.cast::<ReceiverHandle>() };
    let stats = receiver.audio.stats();
    // SAFETY: out was validated above.
    unsafe {
        *out = Opv2AudioStats {
            received: stats.received,
            duplicates: stats.duplicates,
            late: stats.late,
            recovered: stats.recovered,
            lost: stats.lost,
            nacks: stats.nacks,
            malformed: receiver.receiver.malformed_audio(),
        };
    }
    0
}

/// Poll reorder deadlines and encode NACKs for the caller's TCP control plane.
/// # Safety
/// Handle must be live and exclusively accessed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_poll(handle: *mut c_void) -> u8 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: The caller owns this live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    let now = Instant::now();
    let rtt = receiver.receiver.rtt_at(now);
    receiver.reorderer.set_grace(reorder_grace(rtt));
    let output = receiver.reorderer.flush(now);
    receiver.push_ready_frames(output);
    for nack in receiver.receiver.nack_candidates(
        now,
        NackPolicy::adaptive(rtt).within_frame(receiver.frame_interval),
    ) {
        if receiver.controls.len() < 64
            && let Ok(encoded) = encode_nack(&nack)
        {
            receiver.controls.push_back(encoded);
        }
    }
    receiver.pump_audio(now);
    if let Some(nack) = receiver.audio.nack(now)
        && receiver.controls.len() < 64
        && let Ok(encoded) = encode_nack(&nack)
    {
        receiver.controls.push_back(encoded);
    }
    let spacing = MIN_KEYFRAME_INTERVAL.max(rtt.unwrap_or_default() * 2);
    let due = receiver
        .last_keyframe_request
        .is_none_or(|last| now.saturating_duration_since(last) >= spacing);
    // Keep the request latched until it may be sent.
    let request = receiver.keyframe && due;
    if request {
        receiver.keyframe = false;
        receiver.last_keyframe_request = Some(now);
    }
    u8::from(request)
}

/// # Safety
/// Handle must be live and exclusively accessed, data and len must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_control(
    handle: *mut c_void,
    data: *mut *const u8,
    len: *mut usize,
) -> i32 {
    if handle.is_null() || data.is_null() || len.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    receiver.current_control = receiver.controls.pop_front();
    let Some(control) = &receiver.current_control else {
        return 0;
    };
    // SAFETY: Both output pointers were validated and remain owned by the caller.
    unsafe {
        *data = control.as_ptr();
        *len = control.len();
    }
    1
}

/// Tells the receiver how long one frame is on screen, in microseconds.
///
/// The viewer learns the stream's frame rate from the hello ACK. At 120 fps and
/// above the whole NACK window is capped to one frame interval, because a
/// repair that arrives after the frame's slot is useless (Phase 3 plan 02 M2).
/// Zero clears it, which restores the tuned policy.
///
/// # Safety
/// Handle must be live and exclusively accessed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_set_frame_interval_us(
    handle: *mut c_void,
    interval_us: u32,
) {
    if handle.is_null() {
        return;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    receiver.frame_interval =
        (interval_us > 0).then(|| Duration::from_micros(u64::from(interval_us)));
}

/// Smoothed NACK-to-repair round-trip time in microseconds, or 0 before the
/// first repair. Diagnostics only.
///
/// # Safety
/// Handle must be live and exclusively accessed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_repair_rtt_us(handle: *mut c_void) -> u32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &*handle.cast::<ReceiverHandle>() };
    receiver
        .receiver
        .rtt_at(Instant::now())
        .map_or(0, |rtt| u32::try_from(rtt.as_micros()).unwrap_or(u32::MAX))
}

/// Seals one encoded NACK (from [`opv2_receiver_control`]) for the host's UDP
/// sender port.
///
/// Returns the datagram length written to `out`, 0 when the NACK must go over
/// the TCP control connection instead (unpaired session, or the UDP uplink
/// stopped getting answers), or -1 for invalid arguments or a short buffer.
/// Send the datagram twice a few milliseconds apart; the host ignores the
/// second copy when the first arrived. Only call this when the host
/// advertised the uplink in its hello acknowledgement.
///
/// # Safety
/// Handle must be live and exclusively accessed; `control` must name
/// `control_len` readable bytes and `out` `out_cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_seal_nack(
    handle: *mut c_void,
    control: *const u8,
    control_len: usize,
    out: *mut u8,
    out_cap: usize,
) -> isize {
    if handle.is_null() || control.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    // SAFETY: The caller guarantees the control byte range.
    let encoded = unsafe { slice::from_raw_parts(control, control_len) };
    let Some(sealed) = receiver.receiver.seal_uplink_nack(encoded, Instant::now()) else {
        return 0;
    };
    if sealed.len() > out_cap {
        return -1;
    }
    // SAFETY: `out` has `out_cap >= sealed.len()` writable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(sealed.as_ptr(), out, sealed.len());
    }
    isize::try_from(sealed.len()).unwrap_or(-1)
}

/// # Safety
/// Handle must be live and exclusively accessed; out must have at least 32 bytes (`EXTENDED_FEEDBACK_SIZE`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_report(
    handle: *mut c_void,
    out: *mut u8,
    rtt_ms: u32,
    frame_interval_ms: u32,
) -> i32 {
    if handle.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: The caller owns the live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    let mut report = receiver.receiver.report(Instant::now());
    report.rtt_ms = rtt_ms;
    // Sparse 30 fps video naturally has 33 ms gaps. Report the excess over
    // its negotiated cadence so the sender does not mistake idle time for congestion.
    report.arrival_gap_p95_ms = report.arrival_gap_p95_ms.saturating_sub(frame_interval_ms);
    let encoded = encode_feedback(&report);
    // SAFETY: The caller provides at least 28 writable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), out, encoded.len());
    }
    0
}

/// # Safety
/// Handle must have been created by new and must not be freed more than once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opv2_receiver_free(handle: *mut c_void) {
    if !handle.is_null() {
        // SAFETY: The caller transfers exclusive ownership of the Box back once.
        drop(unsafe { Box::from_raw(handle.cast::<ReceiverHandle>()) });
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;
    use crate::{FecConfig, Fragmenter, FrameRef, HEADER_SIZE};

    #[test]
    fn mobile_adapter_recovers_loss_and_reorders_owned_frames() {
        let mut fragmenter =
            Fragmenter::new(7, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        let handle = opv2_receiver_new(7);
        for (id, keyframe) in [(1, true), (3, false), (2, false)] {
            let payload = vec![id as u8; 29];
            let packets = fragmenter
                .fragment(FrameRef {
                    frame_id: id,
                    pts_us: id * 1000,
                    keyframe,
                    data: &payload,
                    input_seq: None,
                })
                .unwrap();
            // Lose one data shard; the existing Reed-Solomon receiver repairs it.
            for packet in packets.iter().skip(1) {
                // SAFETY: Test owns the live handle and supplies a valid slice.
                let result = unsafe { opv2_receiver_ingest(handle, packet.as_ptr(), packet.len()) };
                assert_eq!(result, 0);
            }
        }
        for expected in [1, 2, 3] {
            let mut frame = Opv2ReceivedFrame::default();
            // SAFETY: Test owns handle and writable output, and copies before the next pop.
            unsafe {
                assert_eq!(opv2_receiver_pop(handle, &raw mut frame), 1);
                assert_eq!(frame.frame_id, expected);
                assert_eq!(
                    slice::from_raw_parts(frame.data, frame.len),
                    vec![expected as u8; 29]
                );
            }
        }
        // SAFETY: Test exclusively owns handle and the writable output arrays.
        unsafe {
            assert_eq!(
                opv2_receiver_pop(handle, &mut Opv2ReceivedFrame::default()),
                0
            );
            let mut report = [0; 28];
            assert_eq!(opv2_receiver_report(handle, report.as_mut_ptr(), 15, 33), 0);
            assert_eq!(crate::decode_feedback(&report).unwrap().rtt_ms, 15);
            opv2_receiver_free(handle);
        }
    }

    fn audio_datagram(sequence: u32) -> Vec<u8> {
        crate::AudioDatagram {
            encoding: crate::AUDIO_ENCODING_OPUS,
            channels: 2,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![crate::AudioFrame {
                sequence,
                pts_us: u64::from(sequence) * 20_000,
                data: vec![sequence as u8; 7],
            }],
        }
        .encode_datagram(8)
        .unwrap()
    }

    #[test]
    fn mobile_adapter_orders_audio_and_emits_audio_nacks() {
        let handle = opv2_receiver_new(8);
        // SAFETY: Test exclusively owns the live handle and output storage.
        unsafe {
            for sequence in [0, 2] {
                let wire = audio_datagram(sequence);
                assert_eq!(opv2_receiver_ingest(handle, wire.as_ptr(), wire.len()), 0);
            }
            let mut audio = Opv2ReceivedAudio::default();
            assert_eq!(opv2_receiver_pop_audio(handle, &raw mut audio), 1);
            assert_eq!(audio.sequence, 0);
            assert_eq!(audio.pts_us, 0);
            assert_eq!(audio.sample_rate, 48_000);
            assert_eq!(audio.encoding, crate::AUDIO_ENCODING_OPUS);
            assert_eq!(slice::from_raw_parts(audio.data, audio.len), [0u8; 7]);
            assert_eq!(
                opv2_receiver_pop_audio(handle, &raw mut audio),
                0,
                "2 waits for 1"
            );

            let state = &mut *handle.cast::<ReceiverHandle>();
            let later = Instant::now() + Duration::from_millis(50);
            let nack = state.audio.nack(later).unwrap();
            assert_eq!(nack.fec_group_id, crate::AUDIO_NACK_GROUP);
            assert_eq!(nack.frame_id, 1);

            let repair = audio_datagram(1);
            assert_eq!(
                opv2_receiver_ingest(handle, repair.as_ptr(), repair.len()),
                0
            );
            for expected in [1, 2] {
                assert_eq!(opv2_receiver_pop_audio(handle, &raw mut audio), 1);
                assert_eq!(audio.sequence, expected);
                assert_eq!(audio.lost_before, 0);
            }
            let mut counters = Opv2AudioStats::default();
            assert_eq!(opv2_receiver_audio_stats(handle, &raw mut counters), 0);
            assert_eq!(counters.received, 3);
            assert_eq!(counters.recovered, 1);
            assert_eq!(counters.lost, 0);
            opv2_receiver_free(handle);
        }
    }

    #[test]
    fn mobile_grace_covers_repair_round_trips_within_bounds() {
        assert_eq!(reorder_grace(None), Duration::from_millis(95));
        assert_eq!(
            reorder_grace(Some(Duration::from_millis(1))),
            Duration::from_millis(60)
        );
        assert_eq!(
            reorder_grace(Some(Duration::from_millis(200))),
            Duration::from_millis(150)
        );
    }

    #[test]
    fn keyframe_requests_are_rate_limited_but_stay_latched() {
        let handle = opv2_receiver_new(3);
        // SAFETY: Test exclusively owns the live handle.
        unsafe {
            let state = &mut *handle.cast::<ReceiverHandle>();
            state.keyframe = true;
            assert_eq!(opv2_receiver_poll(handle), 1);
            state.keyframe = true;
            assert_eq!(
                opv2_receiver_poll(handle),
                0,
                "second request inside the interval"
            );
            assert!(state.keyframe, "the request stays latched");
            state.last_keyframe_request = Instant::now().checked_sub(MIN_KEYFRAME_INTERVAL);
            assert_eq!(opv2_receiver_poll(handle), 1);
            opv2_receiver_free(handle);
        }
    }

    #[test]
    fn mobile_adapter_rejects_null_and_malformed_inputs() {
        let handle = opv2_receiver_new(4);
        // SAFETY: Invalid pointer cases return before dereference; live handle is owned here.
        unsafe {
            assert_eq!(
                opv2_receiver_ingest(std::ptr::null_mut(), [1].as_ptr(), 1),
                -1
            );
            assert_eq!(opv2_receiver_ingest(handle, std::ptr::null(), 0), -1);
            assert_eq!(opv2_receiver_ingest(handle, [1].as_ptr(), 1), -1);
            assert_eq!(opv2_receiver_pop(handle, std::ptr::null_mut()), -1);
            opv2_receiver_free(handle);
        }
    }

    #[test]
    fn ready_queue_overflow_blocks_inter_frames_until_idr() {
        let handle = opv2_receiver_new(5);
        // SAFETY: Test exclusively owns the live handle.
        unsafe {
            let state = &mut *handle.cast::<ReceiverHandle>();
            let now = Instant::now();
            let make_frame = |frame_id: u32, keyframe: bool| CompletedFrame {
                frame_id,
                pts_us: frame_id * 16_667,
                keyframe,
                data: vec![1, 2, 3],
                input_seq: None,
            };

            let overflow_frames: Vec<CompletedFrame> = (1..=MAX_READY_FRAMES + 1)
                .map(|idx| make_frame(idx as u32, idx == 1))
                .collect();
            state.push_ready_frames(ReorderOutput {
                frames: overflow_frames,
                needs_keyframe: false,
            });
            assert_eq!(state.frames.len(), 0);
            assert!(state.keyframe);

            let after_overflow = state
                .reorderer
                .push(make_frame((MAX_READY_FRAMES + 2) as u32, false), now);
            state.push_ready_frames(after_overflow);
            assert_eq!(state.frames.len(), 0);

            let next_idr = state
                .reorderer
                .push(make_frame((MAX_READY_FRAMES + 3) as u32, true), now);
            state.push_ready_frames(next_idr);
            assert_eq!(state.frames.len(), 1);
            assert!(!state.keyframe);

            opv2_receiver_free(handle);
        }
    }
}
