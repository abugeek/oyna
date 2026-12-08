//! WASAPI loopback capture for system audio.
//!
//! Opens every active render endpoint in shared mode and lets the first one
//! that actually produces packets own the session: a virtual mixer can be the
//! default and still leave its loopback empty. The mix format is converted to
//! 48 kHz stereo signed 16-bit PCM and emitted as 20 ms frames: PCM as OYN1
//! type 13 on the writer channel, or (when the client negotiated it) Opus as
//! OYN2 audio datagrams when UDP is active, else type 13 encoding 2.
#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::manual_let_else,
    clippy::needless_pass_by_value,
    clippy::too_many_arguments,
    clippy::uninlined_format_args
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::capture::{host_monotonic_us, qpc_us};
use crate::opus::{self, OpusFrameEncoder};
use oyna_protocol::AudioMode;
use oyna_transport::AudioFormat;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    DEVICE_STATE_ACTIVE, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::STGM_READ;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::IUnknown;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects};

use oyna_protocol as protocol;

const OUTPUT_RATE: u32 = 48_000;
const OUTPUT_CHANNELS: u16 = 2;
/// Desk mode's chunk: 20 ms at 48 kHz.
const CHUNK_FRAMES: usize = 960;
/// Game mode's chunk: 10 ms (Phase 3 plan 12 M1).
///
/// Half the audio in flight is half the delay, which is what makes a gunshot
/// and its muzzle flash feel simultaneous. It costs twice the packets for the
/// same bitrate, so it is only worth it in game mode.
const GAME_CHUNK_FRAMES: usize = 480;
const CHUNK_BYTES: usize = CHUNK_FRAMES * OUTPUT_CHANNELS as usize * 2;
/// WASAPI `AUDCLNT_BUFFERFLAGS_SILENT`: buffer bytes must be treated as silence.
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;
/// Number of consecutive silent chunks before a fallback endpoint yields ownership.
const SILENCE_HANDOFF_CHUNKS: u32 = 100;
/// If the capture thread wakes after a long stall, re-anchor instead of
/// emitting a burst of stale timestamps that the client would drop. The
/// anchor is the endpoint's render time now, so this also bounds how far a
/// slow clock-rate difference can drift the stream before it is corrected.
const MAX_PTS_LEAD_US: u64 = 100_000;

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
        // `next` is the frame-count extrapolation from the previous chunk.
        // Accept it only while the render-time anchor stays within one WASAPI
        // buffer of it. A reconnect can leave the anchor on an older session
        // timeline, and a one-way check would keep the stale PTS forever.
        let pts = match self.next_pts_us {
            Some(next)
                if now_us <= next.saturating_add(MAX_PTS_LEAD_US)
                    && next <= now_us.saturating_add(MAX_PTS_LEAD_US) =>
            {
                next
            }
            _ => now_us,
        };
        let advance_us = (frames as u64 * 1_000_000) / u64::from(OUTPUT_RATE);
        self.next_pts_us = Some(pts.saturating_add(advance_us));
        pts
    }
}

/// The engine's audio output handle, re-exported so the capture thread and the
/// host keep their existing names.
pub use oyna_host_engine::AudioOutput;

/// Sends one Opus frame. Returns false when it was dropped.
///
/// `frame_samples` is the encoder's own frame size, so a game-mode 10 ms frame
/// is announced as 10 ms on the wire and the viewer learns it per packet.
fn send_opus(output: &AudioOutput, pts_us: u64, packet: &[u8], frame_samples: usize) -> bool {
    let frame_duration_us = (frame_samples as u32) * 1_000_000 / opus::SAMPLE_RATE;
    if let Some(sender) = &output.sender {
        let format = AudioFormat {
            sample_rate: opus::SAMPLE_RATE,
            channels: opus::CHANNELS,
            frame_duration_us,
        };
        return sender.send_audio(packet, pts_us, format).is_ok();
    }
    output
        .packet_tx
        .try_send(protocol::opus_audio_packet(
            pts_us,
            opus::SAMPLE_RATE,
            opus::CHANNELS,
            u16::try_from(frame_samples).unwrap_or(960),
            &[packet],
        ))
        .is_ok()
}

#[derive(Debug)]
pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// `mode` holds an [`AudioMode`] as `u8`, updated by control 21.
    pub fn start(
        output: AudioOutput,
        mode: Arc<AtomicU8>,
        game: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        epoch_us: Arc<AtomicU64>,
        bitrate_bps: i32,
        redundancy: u8,
    ) -> Result<Self, String> {
        if let Some(sender) = &output.sender
            && redundancy > 0
            && let Err(error) = sender.set_audio_redundancy(redundancy)
        {
            tracing::warn!(%error, "failed to set audio redundancy");
        }
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("oyna-audio".to_string())
            .spawn(move || {
                capture_thread(
                    output,
                    mode,
                    game,
                    thread_stop,
                    epoch_us,
                    bitrate_bps,
                    ready_tx,
                );
            })
            .map_err(|error| format!("start audio thread: {error}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                if let Err(error) = join.join() {
                    tracing::debug!(?error, "join.join failed");
                }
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
        if let Some(join) = self.join.take()
            && let Err(error) = join.join()
        {
            tracing::debug!(?error, "join.join failed");
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take()
            && let Err(error) = join.join()
        {
            tracing::debug!(?error, "join.join failed");
        }
    }
}

fn capture_thread(
    output: AudioOutput,
    mode: Arc<AtomicU8>,
    game: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    epoch_us: Arc<AtomicU64>,
    bitrate_bps: i32,
    ready: mpsc::Sender<Result<(), String>>,
) {
    // S_FALSE (already initialised on this thread) is not an error.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_err() {
        tracing::warn!(?com, "CoInitializeEx failed for the audio capture thread");
    }
    match capture_pipelines(bitrate_bps) {
        Ok(pipelines) => {
            if let Err(error) = ready.send(Ok(())) {
                tracing::debug!(?error, "ready.send failed");
            }
            run_capture(pipelines, &output, &mode, &game, &stop, &epoch_us);
        }
        Err(error) => {
            if let Err(error) = ready.send(Err(error)) {
                tracing::debug!(?error, "ready.send failed");
            }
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

/// Names that mean a routing layer rather than the endpoint that renders.
fn looks_virtual(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "sonar",
        "virtual",
        "broadcast",
        "voicemeeter",
        "vb-audio",
        "steam streaming",
        "nvidia broadcast",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Names that indicate a USB microphone monitoring output rather than system speakers.
fn looks_microphone_monitor(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["microphone", "mic)", "mic ", "hands-free"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Returns true when a 16-bit LE PCM chunk carries audible signal above quantization/dither noise.
fn chunk_has_signal(pcm_le: &[u8]) -> bool {
    let (samples, _) = pcm_le.as_chunks::<2>();
    samples
        .iter()
        .any(|bytes| i16::from_le_bytes(*bytes).unsigned_abs() > 64)
}

/// Friendly name from the endpoint's property store, or `None`.
fn endpoint_name(device: &IMMDevice) -> Option<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let key = PKEY_Device_FriendlyName;
        let value = store.GetValue(&raw const key).ok()?;
        let buffer = PropVariantToStringAlloc(&raw const value).ok()?;
        let name = buffer.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(buffer.0.cast()));
        name
    }
}

fn device_id(device: &IMMDevice) -> String {
    unsafe {
        let id = device.GetId().ok();
        let text = id.as_ref().and_then(|value| value.to_string().ok());
        if let Some(value) = id {
            windows::Win32::System::Com::CoTaskMemFree(Some(value.0.cast()));
        }
        text.unwrap_or_default()
    }
}

/// Active render endpoints to monitor, returning `(device, is_default)` pairs.
///
/// When Windows' default playback device is a physical speaker/headphone output,
/// return ONLY that endpoint so USB microphone monitoring jacks (like
/// `Speakers (fifine Microphone)`) or unused HDMI monitors can never hijack
/// system audio capture. Only fall back to enumerating physical/mixer candidates
/// when the default endpoint itself is a virtual mixer or unavailable.
fn render_devices(enumerator: &IMMDeviceEnumerator) -> Result<Vec<(IMMDevice, bool)>, String> {
    let mut devices: Vec<(IMMDevice, bool)> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let default_device = unsafe {
        enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
            .ok()
    };

    if let Some(default) = default_device {
        let default_name = endpoint_name(&default).unwrap_or_default();
        if !looks_virtual(&default_name) {
            tracing::info!(
                endpoint = %default_name,
                "using physical default audio render endpoint exclusively"
            );
            return Ok(vec![(default, true)]);
        }
        tracing::info!(
            endpoint = %default_name,
            "default audio endpoint is virtual; searching active physical endpoints too"
        );
        ids.push(device_id(&default));
        devices.push((default, true));
    }

    unsafe {
        let collection = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(|error| format!("enumerate render endpoints: {error}"))?;
        let count = collection
            .GetCount()
            .map_err(|error| format!("count render endpoints: {error}"))?;
        for index in 0..count {
            if let Ok(device) = collection.Item(index) {
                let id = device_id(&device);
                if ids.contains(&id) {
                    continue;
                }
                let name = endpoint_name(&device).unwrap_or_default();
                if looks_microphone_monitor(&name) {
                    tracing::info!(
                        endpoint = %name,
                        "skipping microphone monitor render endpoint"
                    );
                    continue;
                }
                ids.push(id);
                devices.push((device, false));
            }
        }
    }
    devices.sort_by_key(|(device, _)| looks_virtual(&endpoint_name(device).unwrap_or_default()));
    devices.truncate(6);
    if devices.is_empty() {
        return Err("no active render endpoint".to_string());
    }
    for (device, is_default) in &devices {
        tracing::info!(
            endpoint = %endpoint_name(device).unwrap_or_default(),
            is_default = *is_default,
            "audio render endpoint candidate"
        );
    }
    Ok(devices)
}

/// Per-endpoint Opus state on the capture thread.
#[derive(Debug)]
struct OpusStream {
    encoder: Option<OpusFrameEncoder>,
    /// Encoder creation failed; fall back to PCM for this session.
    failed: bool,
    samples: Vec<i16>,
    bitrate_bps: i32,
    /// Samples per channel in one frame: 960 in desk mode, 480 in game mode.
    frame_samples: usize,
}

impl OpusStream {
    fn new(bitrate_bps: i32) -> Self {
        Self {
            encoder: None,
            failed: false,
            samples: Vec::new(),
            bitrate_bps,
            frame_samples: opus::FRAME_SAMPLES,
        }
    }

    /// Changes the frame size, which starts a new stream.
    ///
    /// A new encoder, not a reconfigured one: the predictor state of a 20 ms
    /// stream says nothing about a 10 ms one, and reusing it would smear the
    /// first frames of the new size.
    fn set_frame_samples(&mut self, frame_samples: usize) {
        if self.frame_samples == frame_samples {
            return;
        }
        self.frame_samples = frame_samples;
        self.encoder = None;
        self.failed = false;
    }

    /// Encodes one chunk of PCM16 LE bytes; None means "send PCM".
    fn encode(&mut self, pcm: &[u8]) -> Option<Result<Vec<u8>, String>> {
        if self.failed {
            return None;
        }
        if self.encoder.is_none() {
            match OpusFrameEncoder::with_frame_samples(self.bitrate_bps, self.frame_samples) {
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

fn capture_pipelines(bitrate_bps: i32) -> Result<Vec<CapturePipeline>, String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)
                .map_err(|error| format!("create audio device enumerator: {error}"))?;
        let devices = render_devices(&enumerator)?;
        let mut pipelines = Vec::new();
        let mut errors = Vec::new();
        for (device, is_default) in devices {
            match CapturePipeline::new(device, is_default, bitrate_bps) {
                Ok(pipeline) => pipelines.push(pipeline),
                Err(error) => errors.push(error),
            }
        }
        if pipelines.is_empty() {
            return Err(format!(
                "no render endpoint could be captured: {}",
                errors.join("; ")
            ));
        }
        if pipelines.len() == 1 {
            pipelines[0].owns_audio = true;
        }
        Ok(pipelines)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndpointRole {
    PhysicalDefault,
    Fallback,
}

/// One endpoint's loopback client and the state of its 20 ms chunking.
struct CapturePipeline {
    name: String,
    role: EndpointRole,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    mix: MixFormat,
    pending: Vec<u8>,
    silence_scratch: Vec<u8>,
    clock: AudioPtsClock,
    resampler: AudioResampler,
    opus: OpusStream,
    epoch_seen: u64,
    last_mode: AudioMode,
    pending_anchor_us: Option<u64>,
    last_qpc_ok: bool,
    dropped: u64,
    opus_errors: u64,
    last_log_us: u64,
    streak: u32,
    silent_chunks: u32,
    owns_audio: bool,
    /// Samples per channel in one chunk: 960 in desk mode, 480 in game mode.
    chunk_frames: usize,
    /// Whether the session is in game mode, as the last poll saw it.
    game: bool,
    /// Optional Win32 auto-reset event signalled by WASAPI when a new loopback
    /// buffer is ready (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`).
    event: *mut std::ffi::c_void,
}

impl Drop for CapturePipeline {
    fn drop(&mut self) {
        if !self.event.is_null() {
            unsafe {
                CloseHandle(self.event);
            }
            self.event = std::ptr::null_mut();
        }
    }
}

impl CapturePipeline {
    fn new(device: IMMDevice, is_default: bool, bitrate_bps: i32) -> Result<Self, String> {
        let name = endpoint_name(&device).unwrap_or_default();
        unsafe {
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|error| format!("{name}: activate audio client: {error}"))?;
            let format_ptr = client
                .GetMixFormat()
                .map_err(|error| format!("{name}: get audio mix format: {error}"))?;
            if format_ptr.is_null() {
                return Err(format!("{name}: audio mix format is null"));
            }
            let format = &*format_ptr;
            let format_tag = format.wFormatTag;
            let bits_per_sample = format.wBitsPerSample;
            let channels = format.nChannels;
            let sample_rate = format.nSamplesPerSec;
            let block_align = format.nBlockAlign;
            if channels == 0 || sample_rate == 0 || bits_per_sample < 8 || block_align == 0 {
                return Err(format!(
                    "{name}: unsupported mix tag={} rate={} channels={} bits={} block={}",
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
            // Prefer event-driven loopback capture so the thread wakes within
            // microseconds of WASAPI committing a buffer. Fall back to polling
            // if a driver rejects EVENTCALLBACK on loopback.
            let mut event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            let initialized = if !event.is_null()
                && client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        1_000_000,
                        0,
                        format_ptr,
                        None,
                    )
                    .is_ok()
                && client.SetEventHandle(HANDLE(event)).is_ok()
            {
                true
            } else {
                if !event.is_null() {
                    CloseHandle(event);
                    event = std::ptr::null_mut();
                }
                false
            };
            if !initialized {
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        1_000_000,
                        0,
                        format_ptr,
                        None,
                    )
                    .map_err(|error| format!("{name}: initialize loopback capture: {error}"))?;
            }
            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|error| format!("{name}: get audio capture service: {error}"))?;
            client
                .Start()
                .map_err(|error| format!("{name}: start audio capture: {error}"))?;
            let role = if is_default && !looks_virtual(&name) {
                EndpointRole::PhysicalDefault
            } else {
                EndpointRole::Fallback
            };
            let owns_audio = role == EndpointRole::PhysicalDefault;
            Ok(Self {
                name,
                role,
                client,
                capture,
                mix,
                pending: Vec::with_capacity(CHUNK_BYTES * 2),
                silence_scratch: Vec::new(),
                clock: AudioPtsClock::default(),
                resampler: AudioResampler::default(),
                opus: OpusStream::new(bitrate_bps),
                epoch_seen: 0,
                last_mode: AudioMode::Off,
                pending_anchor_us: None,
                last_qpc_ok: false,
                dropped: 0,
                opus_errors: 0,
                last_log_us: 0,
                streak: 0,
                silent_chunks: 0,
                owns_audio,
                chunk_frames: CHUNK_FRAMES,
                game: false,
                event,
            })
        }
    }

    /// Drains this endpoint. Returns true when it saw any packet, so the caller
    /// can skip the idle sleep.
    #[allow(clippy::too_many_lines)]
    fn poll(
        &mut self,
        idx: usize,
        total_pipelines: usize,
        output: &AudioOutput,
        mode: &AtomicU8,
        game: &AtomicBool,
        stop: &AtomicBool,
        epoch_us: &AtomicU64,
        owner: &mut Option<usize>,
        other_has_signal: bool,
    ) -> bool {
        let mut packet_frames = match unsafe { self.capture.GetNextPacketSize() } {
            Ok(frames) => frames,
            Err(error) => {
                tracing::warn!(endpoint = %self.name, %error, "audio: GetNextPacketSize failed");
                return false;
            }
        };
        if packet_frames == 0 {
            return false;
        }
        while packet_frames > 0 && !stop.load(Ordering::Relaxed) {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut capture_qpc = 0u64;
            if let Err(error) = unsafe {
                self.capture.GetBuffer(
                    &raw mut data,
                    &raw mut frames,
                    &raw mut flags,
                    None,
                    Some(&raw mut capture_qpc),
                )
            } {
                tracing::warn!(endpoint = %self.name, %error, "audio: GetBuffer failed");
                break;
            }
            let current = AudioMode::from_u8(mode.load(Ordering::Relaxed));
            let session_epoch = epoch_us.load(Ordering::Relaxed);
            if session_epoch != self.epoch_seen {
                self.clock.reset();
                self.pending.clear();
                self.pending_anchor_us = None;
                self.epoch_seen = session_epoch;
            }
            if current != self.last_mode {
                self.opus.reset();
                self.resampler.reset();
                self.last_mode = current;
            }
            // Game mode halves the chunk, which halves the audio in flight
            // (Phase 3 plan 12 M1). The switch happens between chunks, so no
            // frame is ever half of one size and half of the other.
            let game_now = game.load(Ordering::Relaxed);
            if game_now != self.game {
                self.game = game_now;
                self.chunk_frames = if game_now {
                    GAME_CHUNK_FRAMES
                } else {
                    CHUNK_FRAMES
                };
                self.opus.set_frame_samples(self.chunk_frames);
                // The pending buffer holds whole chunks of the old size; drop
                // it rather than emit a short one.
                self.pending.clear();
                self.pending_anchor_us = None;
                tracing::info!(
                    endpoint = %self.name,
                    chunk_frames = self.chunk_frames,
                    "audio: chunk size follows the session mode"
                );
            }
            if current == AudioMode::Off {
                self.clock.reset();
                self.pending.clear();
                self.pending_anchor_us = None;
                self.resampler.reset();
            } else if frames > 0 {
                let silent_buffer = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data.is_null();
                let needed_bytes = frames as usize * self.mix.block_align;
                let bytes = if silent_buffer {
                    self.silence_scratch.clear();
                    self.silence_scratch.resize(needed_bytes, 0);
                    &self.silence_scratch[..]
                } else {
                    unsafe { std::slice::from_raw_parts(data, needed_bytes) }
                };
                let was_empty = self.pending.is_empty();
                self.resampler.append_resampled(
                    &mut self.pending,
                    bytes,
                    frames as usize,
                    self.mix,
                );
                if was_empty {
                    let now_abs = host_monotonic_us();
                    let render_abs = qpc_us(capture_qpc);
                    let sane = capture_qpc != 0 && render_abs.abs_diff(now_abs) <= 250_000;
                    self.last_qpc_ok = sane;
                    let anchor_abs = if sane { render_abs } else { now_abs };
                    let epoch = epoch_us.load(Ordering::Relaxed);
                    self.pending_anchor_us = Some(anchor_abs.saturating_sub(epoch));
                }
                let chunk_bytes = self.chunk_frames * OUTPUT_CHANNELS as usize * 2;
                let chunk_duration_us =
                    self.chunk_frames as u64 * 1_000_000 / u64::from(OUTPUT_RATE);
                let is_physical_default = self.role == EndpointRole::PhysicalDefault;
                while self.pending.len() >= chunk_bytes {
                    let pcm: Vec<u8> = self.pending.drain(..chunk_bytes).collect();
                    let has_signal = !silent_buffer && chunk_has_signal(&pcm);
                    let was_owner = self.owns_audio;
                    let should_send = update_audio_ownership(
                        idx,
                        total_pipelines,
                        is_physical_default,
                        has_signal,
                        &mut self.streak,
                        &mut self.silent_chunks,
                        &mut self.owns_audio,
                        owner,
                        other_has_signal,
                    );
                    if !was_owner && self.owns_audio {
                        tracing::info!(endpoint = %self.name, "audio: endpoint is producing the mix");
                    } else if was_owner && !self.owns_audio {
                        tracing::info!(
                            endpoint = %self.name,
                            "audio: yielding silent fallback endpoint"
                        );
                    }
                    if !should_send {
                        continue;
                    }
                    let epoch = epoch_us.load(Ordering::Relaxed);
                    let now = host_monotonic_us().saturating_sub(epoch);
                    let anchor = self.pending_anchor_us.unwrap_or(now);
                    let pts = self.clock.stamp(anchor, self.chunk_frames);
                    self.pending_anchor_us = Some(anchor.saturating_add(chunk_duration_us));
                    // Paused: keep the clock running, send nothing.
                    if crate::pause::is_paused() {
                        continue;
                    }
                    let encoded = if current == AudioMode::Opus {
                        self.opus.encode(&pcm)
                    } else {
                        None
                    };
                    let sent = match encoded {
                        Some(Ok(packet)) => send_opus(output, pts, &packet, self.chunk_frames),
                        Some(Err(error)) => {
                            self.opus_errors = self.opus_errors.saturating_add(1);
                            if self.opus_errors == 1 || self.opus_errors.is_multiple_of(100) {
                                tracing::warn!(%error, opus_errors = self.opus_errors, "Opus frame dropped");
                            }
                            self.opus.reset();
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
                        self.dropped = self.dropped.saturating_add(1);
                        if self.dropped == 1 || self.dropped.is_multiple_of(100) {
                            tracing::warn!(endpoint = %self.name, dropped = self.dropped, "audio packets dropped by writer queue");
                        }
                    }
                    if now.saturating_sub(self.last_log_us) >= 1_000_000 {
                        self.last_log_us = now;
                        let lead_us = i64::try_from(pts)
                            .unwrap_or(i64::MAX)
                            .saturating_sub(i64::try_from(now).unwrap_or(i64::MAX));
                        tracing::info!(
                            endpoint = %self.name,
                            audio_pts_us = pts,
                            audio_now_us = now,
                            audio_lead_us = lead_us,
                            audio_anchor_us = anchor,
                            audio_qpc_us = qpc_us(capture_qpc).saturating_sub(epoch),
                            qpc_ok = self.last_qpc_ok,
                            audio_pending_bytes = self.pending.len(),
                            audio_dropped = self.dropped,
                            opus_errors = self.opus_errors,
                            resampler_phase = self.resampler.phase_sub,
                            mode = ?current,
                            "audio sync"
                        );
                    }
                }
            }
            if let Err(error) = unsafe { self.capture.ReleaseBuffer(frames) } {
                tracing::warn!(endpoint = %self.name, ?error, "capture.ReleaseBuffer failed");
            }
            packet_frames = unsafe { self.capture.GetNextPacketSize() }.unwrap_or(0);
        }
        true
    }
}

#[allow(clippy::too_many_arguments)]
fn update_audio_ownership(
    pipeline_idx: usize,
    total_pipelines: usize,
    is_physical_default: bool,
    has_signal: bool,
    streak: &mut u32,
    silent_chunks: &mut u32,
    owns_audio: &mut bool,
    owner: &mut Option<usize>,
    other_has_signal: bool,
) -> bool {
    if has_signal {
        *silent_chunks = 0;
        *streak = streak.saturating_add(1);
    } else {
        *silent_chunks = silent_chunks.saturating_add(1);
        *streak = 0;
    }

    if total_pipelines <= 1 {
        *owner = Some(pipeline_idx);
        *owns_audio = true;
        return true;
    }

    if *owner == Some(pipeline_idx) {
        if !is_physical_default && other_has_signal && *silent_chunks >= SILENCE_HANDOFF_CHUNKS {
            *owner = None;
            *owns_audio = false;
            *streak = 0;
            return false;
        }
        *owns_audio = true;
        return true;
    }

    if owner.is_none() && (is_physical_default || *streak >= 3) {
        *owner = Some(pipeline_idx);
        *owns_audio = true;
        return true;
    }

    *owns_audio = false;
    false
}

fn run_capture(
    mut pipelines: Vec<CapturePipeline>,
    output: &AudioOutput,
    mode: &AtomicU8,
    game: &AtomicBool,
    stop: &AtomicBool,
    epoch_us: &AtomicU64,
) {
    let total_pipelines = pipelines.len();
    let mut owner = pipelines.iter().position(|pipeline| pipeline.owns_audio);
    let events: Vec<*mut std::ffi::c_void> = pipelines
        .iter()
        .map(|pipeline| pipeline.event)
        .filter(|event| !event.is_null())
        .take(64)
        .collect();
    if !events.is_empty() {
        tracing::info!(
            event_endpoints = events.len(),
            total_pipelines,
            "audio: event-driven WASAPI loopback active"
        );
    }
    while !stop.load(Ordering::Relaxed) {
        let mut saw = false;
        for idx in 0..total_pipelines {
            let other_has_signal = pipelines
                .iter()
                .enumerate()
                .any(|(other_idx, candidate)| other_idx != idx && candidate.streak >= 3);
            saw |= pipelines[idx].poll(
                idx,
                total_pipelines,
                output,
                mode,
                game,
                stop,
                epoch_us,
                &mut owner,
                other_has_signal,
            );
        }
        if !saw {
            if events.is_empty() {
                thread::sleep(Duration::from_millis(2));
            } else {
                // Instant wakeup when WASAPI commits a render packet; 5 ms
                // ceiling keeps non-event/silent endpoints responsive.
                unsafe {
                    WaitForMultipleObjects(
                        u32::try_from(events.len()).unwrap_or(1),
                        events.as_ptr(),
                        0,
                        5,
                    );
                }
            }
        }
    }
    for pipeline in &pipelines {
        if let Err(error) = unsafe { pipeline.client.Stop() } {
            tracing::warn!(endpoint = %pipeline.name, ?error, "client.Stop failed");
        }
    }
    tracing::info!("audio: capture thread ended");
}

/// 32-bit xorshift generator for TPDF (triangular) dither.
#[derive(Debug, Clone, Copy)]
struct DitherRng {
    state: u32,
}

impl Default for DitherRng {
    fn default() -> Self {
        Self { state: 0x9e37_79b9 }
    }
}

impl DitherRng {
    #[inline]
    fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    /// Triangular probability density function dither in [-1.0, 1.0] LSB.
    #[inline]
    fn sample_tpdf(&mut self) -> f32 {
        let u1 = (self.next_u32() & 0xFFFF) as f32 / 65_536.0;
        let u2 = (self.next_u32() & 0xFFFF) as f32 / 65_536.0;
        u1 - u2
    }
}

/// Continuous-phase cubic Hermite resampler with history across buffer chunks.
#[derive(Debug, Default)]
struct AudioResampler {
    /// Input position of the next output sample, measured from the start of the
    /// next chunk, in units of 1 / OUTPUT_RATE input frames. Negative when the
    /// kernel reaches back into the previous chunk.
    phase_sub: i64,
    /// Ring history of up to 3 previous stereo samples [s(-3), s(-2), s(-1)].
    history: [(f32, f32); 3],
    history_len: usize,
    dither: DitherRng,
}

impl AudioResampler {
    fn reset(&mut self) {
        self.phase_sub = 0;
        self.history_len = 0;
    }

    #[inline]
    fn dither_sample_i16(&mut self, value: f32) -> i16 {
        let dither = self.dither.sample_tpdf();
        let scaled = value.clamp(-1.0, 1.0) * 32_767.0 + dither;
        scaled.round().clamp(-32_768.0, 32_767.0) as i16
    }

    /// 4-point, 3rd-order Catmull-Rom / Hermite cubic interpolation.
    #[inline]
    fn interpolate_cubic(y_prev: f32, y0: f32, y1: f32, y2: f32, t: f32) -> f32 {
        let c0 = y0;
        let c1 = 0.5 * (y1 - y_prev);
        let c2 = y_prev - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
        let c3 = 0.5 * (y2 - y_prev) + 1.5 * (y0 - y1);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    fn sample_at(&self, data: &[u8], mix: MixFormat, frames: usize, index: isize) -> (f32, f32) {
        if index < 0 {
            if self.history_len > 0 {
                let offset = (-index) as usize;
                let hist_idx = self.history_len.saturating_sub(offset);
                self.history[hist_idx]
            } else if frames > 0 {
                (read_sample(data, 0, 0, mix), read_sample(data, 0, 1, mix))
            } else {
                (0.0, 0.0)
            }
        } else {
            let idx = (index as usize).min(frames.saturating_sub(1));
            (
                read_sample(data, idx, 0, mix),
                read_sample(data, idx, 1, mix),
            )
        }
    }

    fn append_resampled(
        &mut self,
        output: &mut Vec<u8>,
        data: &[u8],
        frames: usize,
        mix: MixFormat,
    ) {
        if frames == 0 {
            return;
        }
        let source_rate = mix.sample_rate;
        if source_rate == OUTPUT_RATE {
            for frame in 0..frames {
                let left = read_sample(data, frame, 0, mix);
                let right = read_sample(data, frame, 1, mix);
                output.extend_from_slice(&self.dither_sample_i16(left).to_le_bytes());
                output.extend_from_slice(&self.dither_sample_i16(right).to_le_bytes());
            }
            self.update_history(data, mix, frames);
            self.phase_sub = 0;
            return;
        }

        // The kernel reads up to two input frames ahead of each output position.
        // Positions that need frames not yet received wait for the next chunk
        // instead of reading clamped samples, which would distort the tail.
        let out_rate = i64::from(OUTPUT_RATE);
        let lookahead = 2.min(frames - 1);
        let limit = (frames - lookahead) as i64 * out_rate;
        let step = i64::from(source_rate);
        while self.phase_sub < limit {
            let base = self.phase_sub.div_euclid(out_rate) as isize;
            let rem = self.phase_sub.rem_euclid(out_rate);
            let fraction = rem as f32 / OUTPUT_RATE as f32;

            let (l_prev, r_prev) = self.sample_at(data, mix, frames, base - 1);
            let (l0, r0) = self.sample_at(data, mix, frames, base);
            let (l1, r1) = self.sample_at(data, mix, frames, base + 1);
            let (l2, r2) = self.sample_at(data, mix, frames, base + 2);

            let left = Self::interpolate_cubic(l_prev, l0, l1, l2, fraction);
            let right = Self::interpolate_cubic(r_prev, r0, r1, r2, fraction);

            output.extend_from_slice(&self.dither_sample_i16(left).to_le_bytes());
            output.extend_from_slice(&self.dither_sample_i16(right).to_le_bytes());

            self.phase_sub += step;
        }

        self.update_history(data, mix, frames);
        self.phase_sub -= frames as i64 * out_rate;
    }

    fn update_history(&mut self, data: &[u8], mix: MixFormat, frames: usize) {
        let count = frames.min(3);
        let start = frames - count;
        for i in 0..count {
            let s = (
                read_sample(data, start + i, 0, mix),
                read_sample(data, start + i, 1, mix),
            );
            if self.history_len < 3 {
                self.history[self.history_len] = s;
                self.history_len += 1;
            } else {
                self.history[0] = self.history[1];
                self.history[1] = self.history[2];
                self.history[2] = s;
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One chunk of silence at `frames` per channel, as PCM16 LE bytes.
    fn silence(frames: usize) -> Vec<u8> {
        vec![0; frames * OUTPUT_CHANNELS as usize * 2]
    }

    #[test]
    fn the_opus_stream_switches_frame_size_and_starts_a_new_encoder() {
        let mut stream = OpusStream::new(128_000);
        assert_eq!(stream.frame_samples, opus::FRAME_SAMPLES);
        // A 20 ms chunk encodes as a 20 ms packet.
        let packet = stream
            .encode(&silence(CHUNK_FRAMES))
            .expect("opus")
            .unwrap();
        assert_eq!(packet[0] & 0xF8, 0xFC & 0xF8, "20 ms CELT fullband");

        // Game mode halves it. The old encoder is dropped, so a 20 ms chunk is
        // now refused rather than silently mis-sized.
        stream.set_frame_samples(GAME_CHUNK_FRAMES);
        assert_eq!(stream.frame_samples, GAME_CHUNK_FRAMES);
        assert!(
            stream
                .encode(&silence(CHUNK_FRAMES))
                .expect("opus")
                .is_err()
        );
        let packet = stream
            .encode(&silence(GAME_CHUNK_FRAMES))
            .expect("opus")
            .unwrap();
        assert_eq!(packet[0] & 0xF8, 0xF4 & 0xF8, "10 ms CELT fullband");

        // And back, which is the desk-mode switch.
        stream.set_frame_samples(CHUNK_FRAMES);
        let packet = stream
            .encode(&silence(CHUNK_FRAMES))
            .expect("opus")
            .unwrap();
        assert_eq!(packet[0] & 0xF8, 0xFC & 0xF8, "20 ms CELT fullband again");
    }

    #[test]
    fn setting_the_same_frame_size_keeps_the_encoder() {
        let mut stream = OpusStream::new(128_000);
        let _ = stream
            .encode(&silence(CHUNK_FRAMES))
            .expect("opus")
            .unwrap();
        let before = stream.encoder.as_ref().map(OpusFrameEncoder::frame_samples);
        stream.set_frame_samples(CHUNK_FRAMES);
        let after = stream.encoder.as_ref().map(OpusFrameEncoder::frame_samples);
        assert_eq!(
            before, after,
            "an unchanged size must not restart the stream"
        );
    }

    #[test]
    fn a_game_chunk_is_half_the_bytes_and_half_the_duration() {
        let desk_bytes = CHUNK_FRAMES * OUTPUT_CHANNELS as usize * 2;
        let game_bytes = GAME_CHUNK_FRAMES * OUTPUT_CHANNELS as usize * 2;
        assert_eq!(game_bytes * 2, desk_bytes);
        let desk_us = CHUNK_FRAMES as u64 * 1_000_000 / u64::from(OUTPUT_RATE);
        let game_us = GAME_CHUNK_FRAMES as u64 * 1_000_000 / u64::from(OUTPUT_RATE);
        assert_eq!(desk_us, 20_000);
        assert_eq!(game_us, 10_000);
    }

    #[test]
    fn resampler_preserves_continuous_phase_across_chunks() {
        let mut resampler = AudioResampler::default();
        let mix = MixFormat {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 32,
            block_align: 8,
            is_float: true,
        };
        let mut output = Vec::new();
        // Feed 10 chunks of 441 samples (100 ms total at 44.1 kHz)
        for chunk in 0..10 {
            let mut data = Vec::with_capacity(441 * 8);
            for i in 0..441 {
                let sample_idx = chunk * 441 + i;
                let t = sample_idx as f32 / 44_100.0;
                let val = (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
                data.extend_from_slice(&val.to_le_bytes());
                data.extend_from_slice(&val.to_le_bytes());
            }
            resampler.append_resampled(&mut output, &data, 441, mix);
        }
        // Two input frames of kernel lookahead are held back until the next chunk
        // arrives, so 4410 input frames at 44.1 kHz emit the 4798 output frames
        // whose kernel is complete. Each output frame is 4 bytes (2 x i16).
        assert_eq!(output.len(), 4_798 * 4);
    }

    fn stereo_f32_bytes(values: &[f32]) -> Vec<u8> {
        let mut data = Vec::with_capacity(values.len() * 8);
        for value in values {
            data.extend_from_slice(&value.to_le_bytes());
            data.extend_from_slice(&value.to_le_bytes());
        }
        data
    }

    #[test]
    fn chunked_resampling_matches_one_pass() {
        let mix = MixFormat {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 32,
            block_align: 8,
            is_float: true,
        };
        let total = 4_410usize;
        let samples: Vec<f32> = (0..total)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.7)
            .collect();
        let mut expected = Vec::new();
        AudioResampler::default().append_resampled(
            &mut expected,
            &stereo_f32_bytes(&samples),
            total,
            mix,
        );

        // Chunk sizes of three frames or more; the resampler needs two frames of
        // lookahead to emit a sample without waiting.
        for chunk_len in [441, 100, 7, 3] {
            let mut resampler = AudioResampler::default();
            let mut output = Vec::new();
            for chunk in samples.chunks(chunk_len) {
                resampler.append_resampled(&mut output, &stereo_f32_bytes(chunk), chunk.len(), mix);
            }
            assert!(
                output == expected,
                "chunk size {chunk_len} changed the resampled output"
            );
        }
    }

    #[test]
    fn cubic_resampler_high_snr() {
        let mut resampler = AudioResampler::default();
        let mix = MixFormat {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 32,
            block_align: 8,
            is_float: true,
        };
        let mut output = Vec::new();
        for chunk in 0..20 {
            let mut data = Vec::with_capacity(441 * 8);
            for i in 0..441 {
                let sample_idx = chunk * 441 + i;
                let t = sample_idx as f32 / 44_100.0;
                let val = (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.7;
                data.extend_from_slice(&val.to_le_bytes());
                data.extend_from_slice(&val.to_le_bytes());
            }
            resampler.append_resampled(&mut output, &data, 441, mix);
        }
        let (chunks, _) = output.as_chunks::<4>();
        let mut signal_power: f64 = 0.0;
        let mut noise_power: f64 = 0.0;
        // Skip first 100 frames to avoid initial filter warmup
        for (i, chunk) in chunks.iter().enumerate().skip(100) {
            let left_i16 = i16::from_le_bytes([chunk[0], chunk[1]]);
            let actual = f64::from(left_i16) / 32_767.0;
            let t = i as f64 / 48_000.0;
            let expected = (2.0 * std::f64::consts::PI * 1000.0 * t).sin() * 0.7;
            signal_power += expected.powi(2);
            noise_power += (actual - expected).powi(2);
        }
        let snr = 10.0 * (signal_power / noise_power).log10();
        assert!(snr > 30.0, "Resampler SNR {snr:.1} dB should be > 30 dB");
    }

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

    #[test]
    fn virtual_mixers_are_not_mistaken_for_speakers() {
        assert!(looks_virtual(
            "SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)"
        ));
        assert!(looks_virtual(
            "NVIDIA Broadcast (NVIDIA Virtual Audio Device)"
        ));
        assert!(!looks_virtual("Speakers (fifine Microphone)"));
        assert!(!looks_virtual(
            "MAG 275QF X30 (NVIDIA High Definition Audio)"
        ));
    }

    #[test]
    fn microphone_monitors_are_filtered_from_fallback_candidates() {
        assert!(looks_microphone_monitor("Speakers (fifine Microphone)"));
        assert!(looks_microphone_monitor("Headphones (Blue Yeti Mic)"));
        assert!(looks_microphone_monitor("USB Mic Monitor Output"));
        assert!(looks_microphone_monitor("Headset Hands-Free AG Audio"));
        assert!(!looks_microphone_monitor(
            "Speakers (Realtek High Definition Audio)"
        ));
        assert!(!looks_microphone_monitor(
            "MAG 275QF X30 (NVIDIA High Definition Audio)"
        ));
    }

    #[test]
    fn chunk_signal_detection_filters_dither_and_silence() {
        let silent = vec![0u8; 64];
        assert!(!chunk_has_signal(&silent));

        let mut dither_only = Vec::new();
        for sample in [-2i16, 1, 0, -1, 2, -2] {
            dither_only.extend_from_slice(&sample.to_le_bytes());
        }
        assert!(!chunk_has_signal(&dither_only));

        let mut active = silent;
        active[16..18].copy_from_slice(&120i16.to_le_bytes());
        assert!(chunk_has_signal(&active));
    }

    #[test]
    fn ownership_prefers_signal_and_never_claims_on_silence() {
        let mut owner = None;
        let mut streak_a = 0;
        let mut silent_a = 0;
        let mut owns_a = false;

        // 10 consecutive silent packets must never let a monitoring jack claim ownership.
        for _ in 0..10 {
            assert!(!update_audio_ownership(
                0,
                2,
                false,
                false,
                &mut streak_a,
                &mut silent_a,
                &mut owns_a,
                &mut owner,
                false,
            ));
        }
        assert_eq!(owner, None);

        // 3 consecutive real-signal chunks claim ownership.
        let mut streak_b = 0;
        let mut silent_b = 0;
        let mut owns_b = false;
        assert!(!update_audio_ownership(
            1,
            2,
            false,
            true,
            &mut streak_b,
            &mut silent_b,
            &mut owns_b,
            &mut owner,
            false,
        ));
        assert!(!update_audio_ownership(
            1,
            2,
            false,
            true,
            &mut streak_b,
            &mut silent_b,
            &mut owns_b,
            &mut owner,
            false,
        ));
        assert!(update_audio_ownership(
            1,
            2,
            false,
            true,
            &mut streak_b,
            &mut silent_b,
            &mut owns_b,
            &mut owner,
            false,
        ));
        assert_eq!(owner, Some(1));
    }
}
