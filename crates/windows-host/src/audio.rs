//! WASAPI loopback capture for system audio.
//!
//! Captures the default render endpoint in shared mode, converts the mix
//! format to 48 kHz stereo signed 16-bit PCM, and emits 20 ms frames: PCM as
//! OPV1 type 13 on the writer channel, or (when the client negotiated it)
//! Opus as OPV2 audio datagrams when UDP is active, else type 13 encoding 2.
#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::manual_let_else,
    clippy::needless_pass_by_value,
    clippy::uninlined_format_args
)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;

use crate::capture::host_monotonic_us;
use crate::opus::{self, OpusFrameEncoder};
use crate::protocol::AudioMode;
use orchardpane_transport::{AudioFormat, ThreadedSender};

use windows::core::IUnknown;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::protocol;

const OUTPUT_RATE: u32 = 48_000;
const OUTPUT_CHANNELS: u16 = 2;
const CHUNK_FRAMES: usize = 960; // 20 ms
const CHUNK_BYTES: usize = CHUNK_FRAMES * OUTPUT_CHANNELS as usize * 2;
/// If the capture thread wakes after a long stall, re-anchor instead of
/// emitting a burst of stale timestamps that the client would drop.
const MAX_PTS_LEAD_US: u64 = 500_000;

/// Advances audio presentation time by the number of captured frames rather
/// than by the wall clock at drain time.
///
/// WASAPI can deliver several loopback buffers in one wake. Stamping every
/// 20 ms chunk with "now" collapses their PTS spacing to nearly zero, so the
/// client sees the following chunks as late and discards them. Sample-count
/// continuity keeps the client playout queue stable under exactly the load
/// that causes capture-thread delays.
#[derive(Debug, Default)]
struct AudioPtsClock {
    next_pts_us: Option<u64>,
}

impl AudioPtsClock {
    fn reset(&mut self) {
        self.next_pts_us = None;
    }

    fn stamp(&mut self, now_us: u64, frames: usize) -> u64 {
        let pts = match self.next_pts_us {
            Some(next) if now_us <= next.saturating_add(MAX_PTS_LEAD_US) => next,
            _ => now_us,
        };
        let advance_us = (frames as u64 * 1_000_000) / u64::from(OUTPUT_RATE);
        self.next_pts_us = Some(pts.saturating_add(advance_us));
        pts
    }
}

/// Where encoded audio leaves the host.
pub struct AudioOutput {
    /// Reliable connection (PCM, and Opus when UDP is not active).
    pub packet_tx: tokio_mpsc::Sender<Vec<u8>>,
    /// The session's OPV2 sender; Opus uses it (sealed when paired).
    pub sender: Option<Arc<ThreadedSender>>,
}

impl AudioOutput {
    /// Sends one Opus frame. Returns false when it was dropped.
    fn send_opus(&self, pts_us: u64, packet: &[u8]) -> bool {
        if let Some(sender) = &self.sender {
            let format = AudioFormat {
                sample_rate: opus::SAMPLE_RATE,
                channels: opus::CHANNELS,
                frame_duration_us: opus::FRAME_DURATION_US,
            };
            return sender.send_audio(packet, pts_us, format).is_ok();
        }
        self.packet_tx
            .try_send(protocol::opus_audio_packet(
                pts_us,
                opus::SAMPLE_RATE,
                opus::CHANNELS,
                u16::try_from(opus::FRAME_SAMPLES).unwrap_or(960),
                &[packet],
            ))
            .is_ok()
    }
}

impl std::fmt::Debug for AudioOutput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioOutput")
            .field("udp", &self.sender.is_some())
            .finish_non_exhaustive()
    }
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// `mode` holds an [`AudioMode`] as `u8`, updated by control 21.
    pub fn start(
        output: AudioOutput,
        mode: Arc<AtomicU8>,
        stop: Arc<AtomicBool>,
        epoch_us: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("orchardpane-audio".to_string())
            .spawn(move || {
                capture_thread(output, mode, thread_stop, epoch_us, ready_tx);
            })
            .map_err(|error| format!("start audio thread: {error}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = join.join();
                Err(error)
            }
            Err(RecvTimeoutError::Timeout) => {
                stop.store(true, Ordering::Relaxed);
                Err("audio capture initialization timed out".to_string())
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop.store(true, Ordering::Relaxed);
                Err("audio capture thread exited during initialization".to_string())
            }
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn capture_thread(
    output: AudioOutput,
    mode: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
    epoch_us: Arc<AtomicU64>,
    ready: mpsc::Sender<Result<(), String>>,
) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let initialized = initialize_capture();
    match initialized {
        Ok((client, capture, format)) => {
            let _ = ready.send(Ok(()));
            run_capture(client, capture, format, &output, &mode, &stop, &epoch_us);
        }
        Err(error) => {
            let _ = ready.send(Err(error));
        }
    }
}

#[derive(Clone, Copy)]
struct MixFormat {
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: usize,
    is_float: bool,
}

fn initialize_capture() -> Result<(IAudioClient, IAudioCaptureClient, MixFormat), String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)
                .map_err(|error| format!("create audio device enumerator: {error}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|error| format!("open default render endpoint: {error}"))?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|error| format!("activate audio client: {error}"))?;
        let format_ptr = client
            .GetMixFormat()
            .map_err(|error| format!("get audio mix format: {error}"))?;
        if format_ptr.is_null() {
            return Err("audio mix format is null".to_string());
        }
        let format = &*format_ptr;
        let format_tag = format.wFormatTag;
        let bits_per_sample = format.wBitsPerSample;
        let channels = format.nChannels;
        let sample_rate = format.nSamplesPerSec;
        let block_align = format.nBlockAlign;
        if channels == 0 || sample_rate == 0 || bits_per_sample < 8 || block_align == 0 {
            return Err(format!(
                "unsupported audio mix format tag={} rate={} channels={} bits={} block={}",
                format_tag, sample_rate, channels, bits_per_sample, block_align
            ));
        }
        let is_float =
            format_tag == 3 || (format_tag == 0xFFFE && matches!(bits_per_sample, 32 | 64));
        let mix = MixFormat {
            sample_rate,
            channels,
            bits_per_sample,
            block_align: usize::from(block_align),
            is_float,
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                1_000_000,
                0,
                format_ptr,
                None,
            )
            .map_err(|error| format!("initialize loopback capture: {error}"))?;
        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|error| format!("get audio capture service: {error}"))?;
        client
            .Start()
            .map_err(|error| format!("start audio capture: {error}"))?;
        Ok((client, capture, mix))
    }
}

/// Per-stream Opus state on the capture thread.
#[derive(Debug, Default)]
struct OpusStream {
    encoder: Option<OpusFrameEncoder>,
    /// Encoder creation failed; fall back to PCM for this session.
    failed: bool,
    samples: Vec<i16>,
}

impl OpusStream {
    /// Encodes one 20 ms chunk of PCM16 LE bytes; None means "send PCM".
    fn encode(&mut self, pcm: &[u8]) -> Option<Result<Vec<u8>, String>> {
        if self.failed {
            return None;
        }
        if self.encoder.is_none() {
            match OpusFrameEncoder::new(opus::DEFAULT_BITRATE_BPS) {
                Ok(encoder) => self.encoder = Some(encoder),
                Err(error) => {
                    tracing::error!(%error, "Opus encoder failed; sending PCM");
                    self.failed = true;
                    return None;
                }
            }
        }
        self.samples.clear();
        let (pairs, _) = pcm.as_chunks::<2>();
        self.samples
            .extend(pairs.iter().map(|bytes| i16::from_le_bytes(*bytes)));
        self.encoder
            .as_mut()
            .map(|encoder| encoder.encode(&self.samples))
    }

    /// A new stream starts from fresh encoder state.
    fn reset(&mut self) {
        self.encoder = None;
    }
}

fn run_capture(
    client: IAudioClient,
    capture: IAudioCaptureClient,
    mix: MixFormat,
    output: &AudioOutput,
    mode: &AtomicU8,
    stop: &AtomicBool,
    epoch_us: &AtomicU64,
) {
    let mut pending: Vec<u8> = Vec::with_capacity(CHUNK_BYTES * 2);
    let mut clock = AudioPtsClock::default();
    let mut dropped = 0u64;
    let mut opus_stream = OpusStream::default();
    let mut opus_errors = 0u64;
    let mut last_mode = AudioMode::Off;
    while !stop.load(Ordering::Relaxed) {
        let mut packet_frames = match unsafe { capture.GetNextPacketSize() } {
            Ok(frames) => frames,
            Err(_) => break,
        };
        if packet_frames == 0 {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        while packet_frames > 0 && !stop.load(Ordering::Relaxed) {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if unsafe {
                capture.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
            }
            .is_err()
            {
                break;
            }
            let current = AudioMode::from_u8(mode.load(Ordering::Relaxed));
            if current != last_mode {
                opus_stream.reset();
                last_mode = current;
            }
            if current == AudioMode::Off {
                // Muting discards audio; re-anchor so the first chunk after
                // unmuting is scheduled at the live edge instead of replaying
                // timestamps from the muted interval.
                clock.reset();
                pending.clear();
            } else if frames > 0 {
                // SAFETY: GetBuffer returns `frames * block_align` readable
                // bytes valid until ReleaseBuffer.
                let bytes = if data.is_null() {
                    &[][..]
                } else {
                    unsafe { std::slice::from_raw_parts(data, frames as usize * mix.block_align) }
                };
                append_resampled(&mut pending, bytes, frames as usize, mix);
                while pending.len() >= CHUNK_BYTES {
                    let pcm: Vec<u8> = pending.drain(..CHUNK_BYTES).collect();
                    let epoch = epoch_us.load(Ordering::Relaxed);
                    let now = host_monotonic_us().saturating_sub(epoch);
                    let pts = clock.stamp(now, CHUNK_FRAMES);
                    let encoded = if current == AudioMode::Opus {
                        opus_stream.encode(&pcm)
                    } else {
                        None
                    };
                    let sent = match encoded {
                        Some(Ok(packet)) => output.send_opus(pts, &packet),
                        Some(Err(error)) => {
                            opus_errors = opus_errors.saturating_add(1);
                            if opus_errors == 1 || opus_errors.is_multiple_of(100) {
                                tracing::warn!(%error, opus_errors, "Opus frame dropped");
                            }
                            opus_stream.reset();
                            true
                        }
                        None => output
                            .packet_tx
                            .try_send(protocol::audio_packet(
                                pts,
                                OUTPUT_RATE,
                                u8::try_from(OUTPUT_CHANNELS).unwrap_or(2),
                                &pcm,
                            ))
                            .is_ok(),
                    };
                    if !sent {
                        dropped = dropped.saturating_add(1);
                        if dropped == 1 || dropped.is_multiple_of(100) {
                            tracing::warn!(dropped, "audio packets dropped by writer queue");
                        }
                    }
                }
            }
            let _ = unsafe { capture.ReleaseBuffer(frames) };
            packet_frames = unsafe { capture.GetNextPacketSize() }.unwrap_or(0);
        }
    }
    let _ = unsafe { client.Stop() };
}

fn append_resampled(output: &mut Vec<u8>, data: &[u8], frames: usize, mix: MixFormat) {
    if frames == 0 {
        return;
    }
    let source_rate = mix.sample_rate;
    let out_frames = if source_rate == OUTPUT_RATE {
        frames
    } else {
        ((frames as u64 * u64::from(OUTPUT_RATE)) / u64::from(source_rate)) as usize
    };
    for frame in 0..out_frames {
        let (left, right) = if source_rate == OUTPUT_RATE {
            (
                read_sample(data, frame, 0, mix),
                read_sample(data, frame, 1, mix),
            )
        } else {
            let position = frame as f64 * f64::from(source_rate) / f64::from(OUTPUT_RATE);
            let first = position.floor() as usize;
            let second = (first + 1).min(frames - 1);
            let fraction = (position - first as f64) as f32;
            let left = read_sample(data, first, 0, mix) * (1.0 - fraction)
                + read_sample(data, second, 0, mix) * fraction;
            let right = read_sample(data, first, 1, mix) * (1.0 - fraction)
                + read_sample(data, second, 1, mix) * fraction;
            (left, right)
        };
        output.extend_from_slice(&to_i16(left).to_le_bytes());
        output.extend_from_slice(&to_i16(right).to_le_bytes());
    }
}

fn read_sample(data: &[u8], frame: usize, channel: usize, mix: MixFormat) -> f32 {
    let channel = channel.min(usize::from(mix.channels.saturating_sub(1)));
    let offset = frame
        .saturating_mul(mix.block_align)
        .saturating_add(channel.saturating_mul(usize::from(mix.bits_per_sample / 8)));
    let bytes = match mix.bits_per_sample {
        16 => data.get(offset..offset + 2),
        24 => data.get(offset..offset + 3),
        32 => data.get(offset..offset + 4),
        64 => data.get(offset..offset + 8),
        _ => None,
    };
    let Some(bytes) = bytes else {
        return 0.0;
    };
    if mix.is_float {
        match bytes.len() {
            4 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            8 => {
                let value = f64::from_le_bytes(bytes.try_into().unwrap_or_default());
                value as f32
            }
            _ => 0.0,
        }
    } else {
        match bytes.len() {
            2 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
            3 => {
                let value = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) << 8 >> 8;
                value as f32 / 8_388_608.0
            }
            4 => {
                i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                    / 2_147_483_648.0
            }
            _ => 0.0,
        }
    }
}

fn to_i16(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * 32_767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::{AudioPtsClock, CHUNK_FRAMES};

    #[test]
    fn drain_burst_keeps_20ms_spacing() {
        let mut clock = AudioPtsClock::default();
        let first = clock.stamp(1_000_000, CHUNK_FRAMES);
        let second = clock.stamp(1_000_000, CHUNK_FRAMES);
        let third = clock.stamp(1_000_000, CHUNK_FRAMES);
        assert_eq!(first, 1_000_000);
        assert_eq!(second, 1_020_000);
        assert_eq!(third, 1_040_000);
    }

    #[test]
    fn mute_resets_to_the_live_edge() {
        let mut clock = AudioPtsClock::default();
        assert_eq!(clock.stamp(5_000_000, CHUNK_FRAMES), 5_000_000);
        clock.reset();
        assert_eq!(clock.stamp(9_000_000, CHUNK_FRAMES), 9_000_000);
    }

    #[test]
    fn long_capture_stall_reanchors_instead_of_replaying_stale_audio() {
        let mut clock = AudioPtsClock::default();
        assert_eq!(clock.stamp(1_000_000, CHUNK_FRAMES), 1_000_000);
        assert_eq!(clock.stamp(2_000_000, CHUNK_FRAMES), 2_000_000);
    }
}
