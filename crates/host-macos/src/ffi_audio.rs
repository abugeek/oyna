//! Reading ScreenCaptureKit audio sample buffers, and the output-device probe.
//!
//! Two CoreMedia/CoreAudio calls need raw pointers, so they live here and
//! [`crate::audio`] stays safe Rust: a `CMSampleBuffer`'s `AudioBufferList` has
//! a variable number of trailing `AudioBuffer`s, which the bindings cannot
//! express as a safe reference, and CoreAudio's HAL is a C API.

#![allow(unsafe_code)]
// Sample rates and byte counts cross a CoreAudio/CoreMedia boundary whose widths
// Rust does not model; the signedness and precision conversions are inherent.
#![allow(clippy::cast_sign_loss, clippy::cast_precision_loss)]

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectPropertyAddress, kAudioHardwareNoError,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioObjectUnknown,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsNonInterleaved, kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer,
};

/// `noErr`: the CoreMedia success status.
const NO_ERR: i32 = 0;

/// One audio buffer from ScreenCaptureKit, already interleaved.
pub(crate) struct AudioSample {
    /// Interleaved left/right samples in [-1, 1].
    pub(crate) interleaved: Vec<f32>,
    /// Rate the buffer is in, as the format description states.
    pub(crate) sample_rate: u32,
}

/// Storage for an `AudioBufferList` with room for two buffers.
///
/// ScreenCaptureKit delivers stereo as either one interleaved buffer or two
/// planar ones, so two `AudioBuffer`s must fit. The struct is `repr(C)` and
/// pointer-aligned, which is what CoreMedia requires of the out-parameter.
#[repr(C)]
struct BufferList {
    list: AudioBufferList,
    /// Second buffer for the planar case; `AudioBufferList` only declares one.
    extra: [AudioBuffer; 1],
}

impl BufferList {
    fn empty_buffer() -> AudioBuffer {
        AudioBuffer {
            mNumberChannels: 0,
            mDataByteSize: 0,
            mData: std::ptr::null_mut(),
        }
    }

    fn new() -> Self {
        Self {
            list: AudioBufferList {
                mNumberBuffers: 0,
                mBuffers: [Self::empty_buffer()],
            },
            extra: [Self::empty_buffer()],
        }
    }

    fn size() -> usize {
        std::mem::size_of::<AudioBufferList>() + std::mem::size_of::<AudioBuffer>()
    }

    /// The buffers CoreMedia filled in, borrowed for as long as `self`.
    fn buffers(&self) -> &[AudioBuffer] {
        let count = (self.list.mNumberBuffers as usize).clamp(1, 2);
        // SAFETY: `list.mBuffers` is the first of `mNumberBuffers` trailing
        // `AudioBuffer`s and `BufferList` reserves storage for two; `count` is
        // clamped to that. The borrow is tied to `&self`.
        unsafe { std::slice::from_raw_parts(self.list.mBuffers.as_ptr(), count) }
    }
}

/// Where the samples sit inside one `AudioBuffer`.
#[derive(Debug, Clone, Copy)]
struct Layout {
    /// Bytes between two consecutive samples of one buffer.
    stride: usize,
    /// Whether each channel has its own buffer.
    planar: bool,
}

/// Copies one ScreenCaptureKit audio sample buffer into interleaved `f32`.
///
/// Returns `None` for anything that is not 32-bit float linear PCM with one or
/// two channels — the format the stream is configured for. A surprise format is
/// dropped, not guessed at, so a wrong assumption cannot reach the wire as
/// noise.
pub(crate) fn audio_sample(sample: &CMSampleBuffer) -> Option<AudioSample> {
    // SAFETY: `sample` is alive for the call; the format description it returns
    // is retained for as long as `description` holds it.
    let description = unsafe { sample.format_description() }?;
    // SAFETY: the description is an audio format description (this stream only
    // delivers audio), and the pointer either is null or points into
    // `description`, which is alive.
    let stream = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&description) };
    if stream.is_null() {
        return None;
    }
    // SAFETY: non-null, so it points at the description's own struct, which the
    // borrow above keeps alive.
    let stream: AudioStreamBasicDescription = unsafe { *stream };
    if stream.mFormatID != kAudioFormatLinearPCM
        || stream.mBitsPerChannel != 32
        || stream.mFormatFlags & kAudioFormatFlagIsFloat == 0
    {
        return None;
    }
    let channels = stream.mChannelsPerFrame as usize;
    if channels == 0 || channels > 2 {
        return None;
    }
    let frames = audio_frame_count(sample)?;
    let planar = stream.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
    let layout = Layout {
        // Planar buffers hold one channel each, so consecutive samples are one
        // `f32` apart; interleaved buffers step by the whole frame.
        stride: if planar {
            std::mem::size_of::<f32>()
        } else {
            (stream.mBytesPerFrame as usize).max(channels * std::mem::size_of::<f32>())
        },
        planar,
    };

    let mut storage = BufferList::new();
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    // SAFETY: `storage` is a correctly aligned buffer of the size passed, the
    // sample is alive, and `block` is a valid out-pointer.
    let status = unsafe {
        sample.audio_buffer_list_with_retained_block_buffer(
            std::ptr::null_mut(),
            &raw mut storage.list,
            BufferList::size(),
            None,
            None,
            0,
            &raw mut block,
        )
    };
    // CoreMedia hands back the block buffer retained (+1), and `storage`
    // points into it. Owning it here releases it when this function returns,
    // after the samples are copied out. Leaking it starved ScreenCaptureKit's
    // buffer pool: capture stopped after ~60 buffers (about 1.2 s) every time.
    // SAFETY: a non-null `block` is the +1 reference the call above returned,
    // and nothing else releases it.
    let _block = NonNull::new(block).map(|block| unsafe { CFRetained::from_raw(block) });
    if status != NO_ERR {
        return None;
    }
    let interleaved = interleave(&storage, layout, frames, channels)?;
    Some(AudioSample {
        interleaved,
        sample_rate: stream.mSampleRate.round() as u32,
    })
}

/// Frame count of one audio sample buffer.
fn audio_frame_count(sample: &CMSampleBuffer) -> Option<usize> {
    // SAFETY: `sample` is alive; the call only reads it.
    let frames = unsafe { sample.num_samples() };
    usize::try_from(frames).ok().filter(|frames| *frames > 0)
}

/// Copies the buffers into interleaved stereo, clamped and NaN-free.
fn interleave(
    storage: &BufferList,
    layout: Layout,
    frames: usize,
    channels: usize,
) -> Option<Vec<f32>> {
    let buffers = storage.buffers();
    let mut interleaved = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        for channel in 0..2 {
            // A mono stream is sent as the same sample in both channels; the
            // wire format has no mono PCM audio path in use.
            let source = channel.min(channels - 1);
            let (buffer, byte_offset) = if layout.planar {
                (buffers.get(source)?, frame.checked_mul(layout.stride)?)
            } else {
                let frame_offset = frame.checked_mul(layout.stride)?;
                let channel_offset = source.checked_mul(std::mem::size_of::<f32>())?;
                (buffers.first()?, frame_offset.checked_add(channel_offset)?)
            };
            interleaved.push(read_sample(buffer, byte_offset)?);
        }
    }
    Some(interleaved)
}

/// One clamped `f32` sample from a byte offset, or `None` when it runs past the end.
fn read_sample(buffer: &AudioBuffer, offset: usize) -> Option<f32> {
    if offset.checked_add(std::mem::size_of::<f32>())? > buffer.mDataByteSize as usize {
        return None;
    }
    if buffer.mData.is_null() {
        return None;
    }
    // SAFETY: the offset plus one `f32` was checked against the byte size
    // CoreMedia reported for this buffer, and the pointer is non-null.
    // `read_unaligned` because the sample offset only happens to be 4-byte
    // aligned when the format is interleaved; CoreMedia makes no promise here.
    let value =
        unsafe { std::ptr::read_unaligned(buffer.mData.cast::<u8>().add(offset).cast::<f32>()) };
    if value.is_finite() {
        Some(value.clamp(-1.0, 1.0))
    } else {
        // A NaN or infinity would become full-scale noise after the i16
        // conversion; silence is the honest substitute.
        Some(0.0)
    }
}

/// Whether macOS has a default output device to capture.
///
/// With no output device there is nothing to loop back and ScreenCaptureKit
/// would deliver silence; the host asks first so it advertises `audio: false`
/// instead of promising silence.
#[must_use]
pub(crate) fn has_output_device() -> bool {
    let address = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut device = kAudioObjectUnknown;
    let mut size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: `address` is a live, initialised `AudioObjectPropertyAddress`;
    // `size` and `device` are the documented out-parameters and describe their
    // own memory exactly.
    let status = unsafe {
        AudioObjectGetPropertyData(
            u32::try_from(kAudioObjectSystemObject).unwrap_or(1),
            NonNull::from(&address),
            0,
            std::ptr::null::<c_void>(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    if status != kAudioHardwareNoError {
        tracing::warn!(status, "CoreAudio default output device query failed");
        return false;
    }
    // The HAL reports the proxy id 0 (`kAudioObjectUnknown`) when the machine
    // has no output route at all.
    device != kAudioObjectUnknown
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn interleave_handles_planar_stereo_buffers() {
        let mut left = [0.1_f32, 0.2_f32, 0.3_f32];
        let mut right = [-0.1_f32, -0.2_f32, -0.3_f32];
        let mut storage = BufferList::new();
        storage.list.mNumberBuffers = 2;
        storage.list.mBuffers[0] = AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: u32::try_from(std::mem::size_of_val(&left)).expect("size"),
            mData: left.as_mut_ptr().cast(),
        };
        storage.extra[0] = AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: u32::try_from(std::mem::size_of_val(&right)).expect("size"),
            mData: right.as_mut_ptr().cast(),
        };
        let layout = Layout {
            stride: std::mem::size_of::<f32>(),
            planar: true,
        };
        let out = interleave(&storage, layout, 3, 2).expect("planar interleave");
        assert_eq!(out, vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);
    }

    #[test]
    fn interleave_handles_interleaved_stereo_buffers() {
        let mut samples = [0.25_f32, -0.25_f32, 0.5_f32, -0.5_f32, 0.75_f32, -0.75_f32];
        let mut storage = BufferList::new();
        storage.list.mNumberBuffers = 1;
        storage.list.mBuffers[0] = AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: u32::try_from(std::mem::size_of_val(&samples)).expect("size"),
            mData: samples.as_mut_ptr().cast(),
        };
        let layout = Layout {
            stride: 2 * std::mem::size_of::<f32>(),
            planar: false,
        };
        let out = interleave(&storage, layout, 3, 2).expect("interleaved interleave");
        assert_eq!(out, vec![0.25, -0.25, 0.5, -0.5, 0.75, -0.75]);
    }
}
