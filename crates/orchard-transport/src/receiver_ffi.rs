//! C adapter for the existing FEC/reordering receiver. Handles are confined to
//! the caller's decoder actor. Returned frame storage lives until the next pop.
#![allow(unsafe_code, clippy::missing_safety_doc)]

use crate::{encode_feedback, encode_nack, CompletedFrame, FrameReorderer, NackPolicy, Receiver};
use std::{collections::VecDeque, ffi::c_void, slice, time::Instant};

struct ReceiverHandle {
    receiver: Receiver,
    reorderer: FrameReorderer,
    frames: VecDeque<CompletedFrame>,
    current: Option<CompletedFrame>,
    controls: VecDeque<Vec<u8>>,
    current_control: Option<Vec<u8>>,
    keyframe: bool,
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

#[no_mangle]
pub extern "C" fn opv2_receiver_new(session_id: u32) -> *mut c_void {
    Box::into_raw(Box::new(ReceiverHandle {
        receiver: Receiver::with_limits(session_id, 4, 16 * 1024 * 1024),
        reorderer: FrameReorderer::new(),
        frames: VecDeque::new(),
        current: None,
        controls: VecDeque::new(),
        current_control: None,
        keyframe: false,
    }))
    .cast()
}

/// Creates a receiver that only accepts authenticated OPV2 datagrams.
///
/// # Safety
///
/// `token` must point to `token_len` readable bytes; exactly 32 bytes are
/// required. The returned handle must be freed with [`opv2_receiver_free`].
#[no_mangle]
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
    let Ok(receiver) = Receiver::with_limits_and_token(session_id, 4, 16 * 1024 * 1024, &key)
    else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(ReceiverHandle {
        receiver,
        reorderer: FrameReorderer::new(),
        frames: VecDeque::new(),
        current: None,
        controls: VecDeque::new(),
        current_control: None,
        keyframe: false,
    }))
    .cast()
}

/// # Safety
/// Handle must be live, exclusively accessed, and bytes must name len readable bytes.
#[no_mangle]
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
    match receiver.receiver.ingest_datagram(data, now) {
        Ok(Some(frame)) => {
            let output = receiver.reorderer.push(frame, now);
            receiver.keyframe |= output.needs_keyframe;
            receiver.frames.extend(output.frames);
            if receiver.frames.len() > 8 {
                receiver.frames.clear();
                receiver.keyframe = true;
            }
            0
        }
        Ok(None) => 0,
        Err(_) => -1,
    }
}

/// # Safety
/// Handle must be live and exclusively accessed; out must be writable.
#[no_mangle]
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

/// Poll reorder deadlines and encode NACKs for the caller's TCP control plane.
/// # Safety
/// Handle must be live and exclusively accessed.
#[no_mangle]
pub unsafe extern "C" fn opv2_receiver_poll(handle: *mut c_void) -> u8 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: The caller owns this live handle exclusively.
    let receiver = unsafe { &mut *handle.cast::<ReceiverHandle>() };
    let now = Instant::now();
    let output = receiver.reorderer.flush(now);
    receiver.frames.extend(output.frames);
    receiver.keyframe |= output.needs_keyframe;
    for nack in receiver
        .receiver
        .nack_candidates(now, NackPolicy::default())
    {
        if receiver.controls.len() < 64 {
            if let Ok(encoded) = encode_nack(&nack) {
                receiver.controls.push_back(encoded);
            }
        }
    }
    let request = receiver.keyframe;
    receiver.keyframe = false;
    u8::from(request)
}

/// # Safety
/// Handle must be live and exclusively accessed, data and len must be writable.
#[no_mangle]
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

/// # Safety
/// Handle must be live and exclusively accessed; out must have at least 28 bytes.
#[no_mangle]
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
#[no_mangle]
pub unsafe extern "C" fn opv2_receiver_free(handle: *mut c_void) {
    if !handle.is_null() {
        // SAFETY: The caller transfers exclusive ownership of the Box back once.
        drop(unsafe { Box::from_raw(handle.cast::<ReceiverHandle>()) });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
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
}
