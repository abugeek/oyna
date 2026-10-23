//! WASAPI loopback capture for system audio.
//!
//! Captures the default render endpoint in shared mode, converts the mix
//! format to 48 kHz stereo signed 16-bit PCM, and emits 20 ms OPV1 audio
//! packets through the session's writer channel.
#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::cast_possible_truncation
)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc as tokio_mpsc;

use crate::capture::host_monotonic_us;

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

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start(
        packet_tx: tokio_mpsc::Sender<Vec<u8>>,
        enabled: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        epoch_us: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let thread_enabled = Arc::clone(&enabled);
        let join = thread::Builder::new()
            .name("orchardpane-audio".to_string())
            .spawn(move || {
                capture_thread(packet_tx, thread_enabled, thread_stop, epoch_us, ready_tx)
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
    packet_tx: tokio_mpsc::Sender<Vec<u8>>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    epoch_us: Arc<AtomicU64>,
    ready: mpsc::Sender<Result<(), String>>,
) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let initialized = initialize_capture();
    match initialized {
        Ok((client, capture, format)) => {
            let _ = ready.send(Ok(()));
            run_capture(client, capture, format, packet_tx, enabled, stop, epoch_us);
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

fn run_capture(
    client: IAudioClient,
    capture: IAudioCaptureClient,
    mix: MixFormat,
    packet_tx: tokio_mpsc::Sender<Vec<u8>>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    epoch_us: Arc<AtomicU64>,
) {
    let mut pending: Vec<u8> = Vec::with_capacity(CHUNK_BYTES * 2);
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
            if frames > 0 && enabled.load(Ordering::Relaxed) {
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
                    let pts = host_monotonic_us().saturating_sub(epoch);
                    let _ = packet_tx.try_send(protocol::audio_packet(
                        pts,
                        OUTPUT_RATE,
                        u8::try_from(OUTPUT_CHANNELS).unwrap_or(2),
                        &pcm,
                    ));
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
