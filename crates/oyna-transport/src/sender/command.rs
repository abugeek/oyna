use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;

use crate::audio::AudioFormat;
use crate::nack::NackRequest;

/// Encoded access-unit storage owned either by the sender or by the platform
/// callback. A borrowed frame holds its backing buffer until this command is
/// sent, evicted, or the queue closes; the release callback runs exactly once.
pub(super) enum FrameData {
    Owned(Vec<u8>),
    Borrowed(BorrowedFrame),
}

impl FrameData {
    pub(super) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(data) => data,
            Self::Borrowed(data) => data.as_slice(),
        }
    }
}

impl fmt::Debug for FrameData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrameData")
            .field("len", &self.as_slice().len())
            .finish_non_exhaustive()
    }
}

/// A platform-owned encoded frame. The caller guarantees `ptr` is readable for
/// `len` bytes and that `release(context)` is safe exactly once.
pub(super) struct BorrowedFrame {
    pub(super) ptr: NonNull<u8>,
    pub(super) len: usize,
    pub(super) context: *mut c_void,
    pub(super) release: unsafe extern "C" fn(*mut c_void),
}

impl BorrowedFrame {
    pub(super) fn as_slice(&self) -> &[u8] {
        // SAFETY: The handoff contract guarantees the buffer remains valid and
        // readable until this frame is dropped.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for BorrowedFrame {
    fn drop(&mut self) {
        // SAFETY: The handoff contract requires the callback to be valid for
        // this context and to be invoked exactly once.
        unsafe { (self.release)(self.context) }
    }
}

// SAFETY: The pointer is only dereferenced by the sender thread, and the
// platform release callback keeps the backing allocation alive until Drop.
unsafe impl Send for BorrowedFrame {}

#[derive(Debug)]
pub(super) enum Command {
    Frame {
        frame_id: u32,
        pts_us: u32,
        keyframe: bool,
        data: FrameData,
        /// Highest input sequence the host had applied at capture time
        /// (Phase 3 plan 14 M7). `None` when the host is not tagging.
        input_seq: Option<u32>,
    },
    Audio {
        pts_us: u64,
        format: AudioFormat,
        data: Vec<u8>,
    },
    Nack(NackRequest),
    SetBitrate(u32),
    SetParity(u8),
    SetAudioRedundancy(u8),
    SetDelayGradient(bool),
    /// Highest contiguous input sequence the host has applied (plan 10 M2).
    InputAck(u32),
    /// Rumble for one pad, already encoded by the host (Phase 3 plan 03).
    Rumble(Vec<u8>),
}
