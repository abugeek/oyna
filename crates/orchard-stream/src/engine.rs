//! OrchardStream Adaptive Streaming Engine & Content Classifier.
//!
//! Orchestrates Content-Adaptive Hybrid Streaming:
//! - High-motion detection for video / fast delta streaming
//! - 120ms stationary tile settling detection -> triggers bit-exact 4:4:4 Zstd text refinement
//! - Real-time QoS feedback and metrics monitoring
//! - Adaptive switching across UltraText, BalancedAdaptive, HighFramerate, and LanBroadcast

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::protocol::{
    ControlMessage, LosslessTilePacket, StreamingQualityMode, VideoCodec, VideoFramePacket,
};
use crate::tile_codec::{TileCompression, ZstdDeltaTileEncoder};

/// Settling threshold: after a 64x64 tile has ceased changing for 120ms,
/// send a bit-exact lossless 4:4:4 refinement tile.
pub const TEXT_REFINEMENT_SETTLE_MS: u64 = 120;
pub const DEFAULT_TILE_SIZE: usize = 64;

/// Real-time streaming metrics exposed to UI HUD and telemetry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamingMetrics {
    pub current_mode: StreamingQualityMode,
    pub active_codec: VideoCodec,
    /// Presentation rate: how many times per second the UI re-presented the
    /// last GPU texture. This is a renderer health number and is NOT the rate
    /// at which new frames arrive from the peer.
    pub fps: u32,
    /// True end-to-end decode rate: new framebuffer frames actually received
    /// and decoded from the peer per second. This is the number a user should
    /// trust for smoothness; on an idle screen it decays to zero.
    pub stream_fps: u32,
    /// Smoothed time between consecutive decoded frames, in milliseconds.
    /// `0.0` while no frames are arriving.
    pub frame_time_ms: f64,
    pub bandwidth_kbps: u64,
    /// True bytes received from the socket per second (wire bandwidth). This
    /// is the number that reflects network usage; `bandwidth_kbps` measures
    /// decoded pixel throughput (RGBA forwarded to the renderer) and is much
    /// larger for lossless codecs.
    pub network_kbps: u64,
    pub rtt_ms: f64,
    pub decode_time_ms: f64,
    pub packet_loss_pct: f32,
    /// Encoding the server is actually using for framebuffer rectangles (for
    /// example `"Apple 0x3ea (RGB565)"`). Empty until the first frame arrives;
    /// unlike `active_codec` this reflects the negotiated wire codec, not the
    /// quality preset's preferred media codec.
    pub active_encoding: String,
    /// Transport actually in use for this session, for example
    /// `"Apple Screen Sharing (RFB 3.889)"` or `"OrchardStream (QUIC)"`.
    pub transport: String,
    pub total_video_frames: u64,
    pub total_lossless_tiles: u64,
    pub multicast_enabled: bool,
}

impl Default for StreamingMetrics {
    fn default() -> Self {
        Self {
            current_mode: StreamingQualityMode::BalancedAdaptive,
            active_codec: VideoCodec::H264,
            fps: 60,
            stream_fps: 0,
            frame_time_ms: 0.0,
            bandwidth_kbps: 0,
            network_kbps: 0,
            rtt_ms: 1.5,
            decode_time_ms: 0.8,
            packet_loss_pct: 0.0,
            active_encoding: String::new(),
            transport: String::new(),
            total_video_frames: 0,
            total_lossless_tiles: 0,
            multicast_enabled: false,
        }
    }
}

/// Output from processing a captured desktop frame through the hybrid pipeline.
#[derive(Debug, Default)]
pub struct FrameProcessingOutput {
    pub frame_id: u64,
    pub video_frames: Vec<VideoFramePacket>,
    pub refinement_tiles: Vec<LosslessTilePacket>,
    pub dirty_tile_count: usize,
    pub refined_tile_count: usize,
    pub total_encoded_bytes: usize,
}

/// Content-adaptive tile status tracker.
#[derive(Debug, Clone)]
struct TileState {
    last_modified: Instant,
    refined: bool,
}

/// Core streaming engine coordinating hybrid encoding, text refinement, and QoS.
#[derive(Debug)]
pub struct StreamEngine {
    pub width: u32,
    pub height: u32,
    pub tile_size: usize,
    pub quality_mode: StreamingQualityMode,
    pub codec: VideoCodec,
    pub compression_codec: TileCompression,
    pub metrics: StreamingMetrics,
    frame_counter: u64,
    tile_states: HashMap<(u16, u16), TileState>,
    tile_encoder: ZstdDeltaTileEncoder,
    last_stats_update: Instant,
    bytes_since_last_update: usize,
    frames_since_last_update: u32,
    network_bytes_since_last_update: u64,
    /// Decoded frames recorded in the current telemetry window (from
    /// `record_incoming_frame`), used to derive the true `stream_fps`.
    decoded_frames_since_last_update: u32,
    /// Instant of the most recent decoded frame, for `frame_time_ms`.
    last_decoded_frame_at: Option<Instant>,
    /// Reused current-tile buffer; only filled when a dirty tile needs encoding.
    scratch_curr: Vec<u8>,
    /// Reused previous-tile buffer for XOR deltas.
    scratch_prev: Vec<u8>,
}

impl StreamEngine {
    pub fn new(width: u32, height: u32, mode: StreamingQualityMode) -> Self {
        let codec = match mode {
            StreamingQualityMode::UltraText => VideoCodec::ZstdLossless,
            StreamingQualityMode::BalancedAdaptive | StreamingQualityMode::LanBroadcast => {
                VideoCodec::H264
            }
            StreamingQualityMode::HighFramerate => VideoCodec::Hevc,
        };

        let comp_mode = if mode == StreamingQualityMode::HighFramerate {
            TileCompression::Lz4
        } else {
            TileCompression::Zstd
        };

        Self {
            width,
            height,
            tile_size: DEFAULT_TILE_SIZE,
            quality_mode: mode,
            codec,
            compression_codec: comp_mode,
            metrics: StreamingMetrics {
                current_mode: mode,
                active_codec: codec,
                multicast_enabled: mode == StreamingQualityMode::LanBroadcast,
                ..Default::default()
            },
            frame_counter: 0,
            tile_states: HashMap::new(),
            tile_encoder: ZstdDeltaTileEncoder::new(1),
            last_stats_update: Instant::now(),
            bytes_since_last_update: 0,
            frames_since_last_update: 0,
            network_bytes_since_last_update: 0,
            decoded_frames_since_last_update: 0,
            last_decoded_frame_at: None,
            scratch_curr: Vec::new(),
            scratch_prev: Vec::new(),
        }
    }

    pub fn set_quality_mode(&mut self, mode: StreamingQualityMode) {
        self.quality_mode = mode;
        self.codec = match mode {
            StreamingQualityMode::UltraText => VideoCodec::ZstdLossless,
            StreamingQualityMode::BalancedAdaptive | StreamingQualityMode::LanBroadcast => {
                VideoCodec::H264
            }
            StreamingQualityMode::HighFramerate => VideoCodec::Hevc,
        };
        self.metrics.current_mode = mode;
        self.metrics.active_codec = self.codec;
        self.metrics.multicast_enabled = mode == StreamingQualityMode::LanBroadcast;

        self.compression_codec = if mode == StreamingQualityMode::HighFramerate {
            TileCompression::Lz4
        } else {
            TileCompression::Zstd
        };
        tracing::info!(?mode, codec = ?self.codec, "Switched streaming quality mode");
    }

    /// Process a captured BGRA frame against the previous frame, applying content-adaptive
    /// classification (video motion vs stationary 120ms lossless text refinement).
    #[allow(
        clippy::manual_is_multiple_of,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn process_frame(
        &mut self,
        curr_bgra: &[u8],
        prev_bgra: &[u8],
    ) -> Result<FrameProcessingOutput, crate::tile_codec::TileCodecError> {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let frame_id = self.frame_counter;
        let now = Instant::now();

        let mut output = FrameProcessingOutput {
            frame_id,
            ..Default::default()
        };

        let tiles_x = (self.width as usize).div_ceil(self.tile_size);
        let tiles_y = (self.height as usize).div_ceil(self.tile_size);
        let stride = (self.width as usize).checked_mul(4).ok_or(
            crate::tile_codec::TileCodecError::FrameSizeMismatch {
                len: curr_bgra.len(),
                required: usize::MAX,
            },
        )?;
        let required = stride.checked_mul(self.height as usize).ok_or(
            crate::tile_codec::TileCodecError::FrameSizeMismatch {
                len: curr_bgra.len(),
                required: usize::MAX,
            },
        )?;

        // Validate both frames once, here. Every tile then indexes within
        // `required`, because x/tile_w are bounded by width and y/tile_h by
        // height, so the inner row slices below are provably in range.
        if curr_bgra.len() < required {
            return Err(crate::tile_codec::TileCodecError::FrameSizeMismatch {
                len: curr_bgra.len(),
                required,
            });
        }
        // An empty previous frame means "first frame": compare against zero.
        let prev_frame = if prev_bgra.is_empty() {
            None
        } else {
            if prev_bgra.len() < required {
                return Err(crate::tile_codec::TileCodecError::FrameSizeMismatch {
                    len: prev_bgra.len(),
                    required,
                });
            }
            Some(prev_bgra)
        };

        let mut dirty_tiles = 0;
        let mut refined_tiles = 0;

        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                let x = (tx * self.tile_size) as u16;
                let y = (ty * self.tile_size) as u16;
                let tile_w =
                    ((self.width as usize - tx * self.tile_size).min(self.tile_size)) as u16;
                let tile_h =
                    ((self.height as usize - ty * self.tile_size).min(self.tile_size)) as u16;

                let x = x as usize;
                let y = y as usize;
                let tile_w = tile_w as usize;
                let tile_h = tile_h as usize;
                let key = (x as u16, y as u16);

                // Steady-state path: compare borrowed rows, no tile allocation.
                let is_dirty = tile_changed(curr_bgra, prev_frame, stride, x, y, tile_w, tile_h);

                if is_dirty {
                    dirty_tiles += 1;
                    self.tile_states.insert(
                        key,
                        TileState {
                            last_modified: now,
                            refined: false,
                        },
                    );

                    // In UltraText mode, encode every dirty tile immediately as lossless delta
                    if self.quality_mode == StreamingQualityMode::UltraText {
                        fill_tile(
                            &mut self.scratch_curr,
                            curr_bgra,
                            stride,
                            x,
                            y,
                            tile_w,
                            tile_h,
                        );
                        if let Some(prev) = prev_frame {
                            fill_tile(&mut self.scratch_prev, prev, stride, x, y, tile_w, tile_h);
                        } else {
                            self.scratch_prev.clear();
                            self.scratch_prev.resize(tile_w * tile_h * 4, 0);
                        }
                        let compressed = self.tile_encoder.encode_tile(
                            &self.scratch_curr,
                            &self.scratch_prev,
                            self.compression_codec,
                        )?;
                        output.total_encoded_bytes += compressed.len();
                        output.refinement_tiles.push(LosslessTilePacket {
                            frame_id,
                            x: x as u16,
                            y: y as u16,
                            width: tile_w as u16,
                            height: tile_h as u16,
                            compressed_tile: compressed,
                        });
                    }
                } else {
                    // Tile is not dirty this frame: check if it has settled for >= 120ms
                    // and requires lossless text refinement!
                    let mut should_refine = false;
                    if let Some(state) = self.tile_states.get_mut(&key) {
                        let elapsed = now.duration_since(state.last_modified);
                        if !state.refined
                            && elapsed >= Duration::from_millis(TEXT_REFINEMENT_SETTLE_MS)
                        {
                            state.refined = true;
                            should_refine = true;
                        }
                    }
                    if should_refine {
                        refined_tiles += 1;
                        fill_tile(
                            &mut self.scratch_curr,
                            curr_bgra,
                            stride,
                            x,
                            y,
                            tile_w,
                            tile_h,
                        );
                        // Not dirty, so the previous tile is identical to this one.
                        let compressed = self.tile_encoder.encode_tile(
                            &self.scratch_curr,
                            &self.scratch_curr,
                            self.compression_codec,
                        )?;
                        output.total_encoded_bytes += compressed.len();
                        output.refinement_tiles.push(LosslessTilePacket {
                            frame_id,
                            x: x as u16,
                            y: y as u16,
                            width: tile_w as u16,
                            height: tile_h as u16,
                            compressed_tile: compressed,
                        });
                    }
                }
            }
        }

        output.dirty_tile_count = dirty_tiles;
        output.refined_tile_count = refined_tiles;

        // If dirty tiles detected or Balanced/HighFramerate mode, produce video frame packet
        if dirty_tiles > 0 && self.quality_mode != StreamingQualityMode::UltraText {
            let is_keyframe = frame_id == 1 || (frame_id % 300 == 0);
            output.video_frames.push(VideoFramePacket {
                frame_id,
                is_keyframe,
                codec: self.codec,
                timestamp_us: u64::try_from(now.elapsed().as_micros()).unwrap_or(u64::MAX),
                data: curr_bgra.to_vec(),
            });
            output.total_encoded_bytes += curr_bgra.len();
        }

        // Update statistics
        self.bytes_since_last_update += output.total_encoded_bytes;
        self.frames_since_last_update += 1;
        self.metrics.total_video_frames += output.video_frames.len() as u64;
        self.metrics.total_lossless_tiles += output.refinement_tiles.len() as u64;

        if now.duration_since(self.last_stats_update) >= Duration::from_secs(1) {
            let elapsed_sec = now.duration_since(self.last_stats_update).as_secs_f64();
            self.metrics.fps =
                (f64::from(self.frames_since_last_update) / elapsed_sec).round() as u32;
            self.metrics.bandwidth_kbps = ((self.bytes_since_last_update as f64 * 8.0)
                / (elapsed_sec * 1000.0))
                .round() as u64;

            self.last_stats_update = now;
            self.bytes_since_last_update = 0;
            self.frames_since_last_update = 0;
        }

        Ok(output)
    }

    /// Ingests incoming QoS feedback from the remote peer and adapts streaming parameters.
    pub fn handle_qos_feedback(&mut self, qos: &ControlMessage) {
        if let ControlMessage::QoSFeedback {
            rtt_ms,
            decode_time_ms,
            packet_loss_pct,
            fps,
        } = qos
        {
            self.metrics.rtt_ms = *rtt_ms;
            self.metrics.decode_time_ms = *decode_time_ms;
            self.metrics.packet_loss_pct = *packet_loss_pct;
            tracing::debug!(
                rtt_ms,
                decode_time_ms,
                packet_loss_pct,
                remote_fps = fps,
                "Received peer QoS telemetry"
            );

            // Adaptive bitrate / codec throttling on excessive packet loss
            if *packet_loss_pct > 5.0 && self.quality_mode == StreamingQualityMode::HighFramerate {
                tracing::warn!(
                    packet_loss_pct,
                    "High packet loss detected on LAN: throttling down to BalancedAdaptive"
                );
                self.set_quality_mode(StreamingQualityMode::BalancedAdaptive);
            }
        }
    }

    pub fn get_metrics(&self) -> StreamingMetrics {
        self.metrics.clone()
    }

    /// Ingests incoming network frame telemetry from client reader loop,
    /// updating real-time bandwidth kbps, FPS, decode duration, and tile counts.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    /// Records one decoded frame.
    ///
    /// `lossless_tiles` must be the number of bit-exact refinement tiles the
    /// engine emitted in this frame. For non-OrchardStream peers (standard
    /// RFB / Apple Screen Sharing) there is no tile pipeline, so callers pass
    /// `0`; passing the rectangle count here would mislabel ordinary
    /// rectangles as "4:4:4 refinement tiles" in the HUD.
    pub fn record_incoming_frame(
        &mut self,
        bytes_received: usize,
        decode_time_ms: f64,
        lossless_tiles: usize,
    ) {
        let now = Instant::now();
        self.bytes_since_last_update += bytes_received;
        self.frames_since_last_update += 1;
        self.decoded_frames_since_last_update += 1;
        self.metrics.total_lossless_tiles += lossless_tiles as u64;
        self.metrics.total_video_frames += 1;
        self.metrics.decode_time_ms = decode_time_ms;

        // True inter-frame timing: the interval between successive decoded
        // frames is the honest smoothness signal, independent of how often the
        // UI re-presents the cached texture.
        if let Some(prev) = self.last_decoded_frame_at {
            let delta_ms = now.duration_since(prev).as_secs_f64() * 1000.0;
            self.metrics.frame_time_ms = if self.metrics.frame_time_ms <= 0.0 {
                delta_ms
            } else {
                self.metrics.frame_time_ms * 0.75 + delta_ms * 0.25
            };
        }
        self.last_decoded_frame_at = Some(now);

        self.flush_metrics_if_due(now);
    }

    /// Recomputes the telemetry window once 500 ms have elapsed. Both frame
    /// arrivals and raw socket reads drive this, so throughput is attributed
    /// even when the server sends non-frame traffic, and the idle tick lets
    /// FPS/bandwidth decay to zero once the remote screen goes quiet.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn flush_metrics_if_due(&mut self, now: Instant) {
        if now.duration_since(self.last_stats_update) < Duration::from_millis(500) {
            return;
        }
        let elapsed_sec = now.duration_since(self.last_stats_update).as_secs_f64();
        if elapsed_sec > 0.0 {
            self.metrics.fps =
                (f64::from(self.frames_since_last_update) / elapsed_sec).round() as u32;
            self.metrics.stream_fps =
                (f64::from(self.decoded_frames_since_last_update) / elapsed_sec).round() as u32;
            // A stalled peer must read as a stalled stream: if no frame has been
            // decoded recently, decay the frame-time estimate rather than
            // leaving the last burst's value frozen on screen.
            if self
                .last_decoded_frame_at
                .is_none_or(|t| now.duration_since(t) > Duration::from_millis(500))
            {
                self.metrics.frame_time_ms = 0.0;
            }
            self.metrics.bandwidth_kbps = ((self.bytes_since_last_update as f64 * 8.0)
                / (elapsed_sec * 1000.0))
                .round() as u64;
            self.metrics.network_kbps = ((self.network_bytes_since_last_update as f64 * 8.0)
                / (elapsed_sec * 1000.0))
                .round() as u64;
        }
        self.last_stats_update = now;
        self.bytes_since_last_update = 0;
        self.frames_since_last_update = 0;
        self.decoded_frames_since_last_update = 0;
        self.network_bytes_since_last_update = 0;
    }

    /// Adds raw socket bytes received since the last call. Flushed to
    /// `metrics.network_kbps` by the same 500 ms window that drives FPS.
    pub fn record_network_bytes(&mut self, bytes: u64) {
        self.network_bytes_since_last_update =
            self.network_bytes_since_last_update.saturating_add(bytes);
        self.flush_metrics_if_due(Instant::now());
    }

    /// Flushes the telemetry window if it is due, without new data. Called from
    /// the UI metrics poll so throughput/FPS fall back to zero while idle.
    pub fn tick(&mut self) {
        self.flush_metrics_if_due(Instant::now());
    }

    /// Records the framebuffer encoding the server is currently using, so the
    /// telemetry overlay can show the negotiated codec instead of the quality
    /// preset's preferred media codec.
    pub fn note_encoding(&mut self, label: Option<&str>) {
        let Some(label) = label else {
            return;
        };
        if self.metrics.active_encoding != label {
            self.metrics.active_encoding.clear();
            self.metrics.active_encoding.push_str(label);
        }
    }

    /// Updates the smoothed round-trip latency estimate (in milliseconds) from
    /// the full request-to-frame turnaround on standard RFB / Apple Screen
    /// Sharing links. Slow samples are preserved (not discarded) so the
    /// displayed latency reflects the lag a user actually feels.
    pub fn record_rtt(&mut self, rtt_ms: f64) {
        if rtt_ms.is_finite() && rtt_ms >= 0.0 {
            let clamped = rtt_ms.clamp(0.1, 500.0);
            if self.metrics.rtt_ms <= 0.0 {
                self.metrics.rtt_ms = clamped;
            } else {
                self.metrics.rtt_ms = self.metrics.rtt_ms * 0.75 + clamped * 0.25;
            }
        }
    }
}

/// Compares one tile row by row on borrowed slices.
///
/// `process_frame` validates both frames against the full stride and height
/// once, so every `off..off + row_bytes` slice here is in range. `None` means
/// the previous frame is the all-zero first frame.
#[expect(
    clippy::indexing_slicing,
    reason = "process_frame validates both frames against the full stride and height before calling this helper"
)]
fn tile_changed(
    curr: &[u8],
    prev: Option<&[u8]>,
    stride: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
) -> bool {
    let row_bytes = w * 4;
    (0..h).any(|row| {
        let off = (y + row) * stride + x * 4;
        match prev {
            Some(prev) => curr[off..off + row_bytes] != prev[off..off + row_bytes],
            None => curr[off..off + row_bytes].iter().any(|&byte| byte != 0),
        }
    })
}

/// Copies one tile into a reusable buffer. Only called for dirty tiles that
/// actually need a contiguous slice for the tile encoder.
#[expect(
    clippy::indexing_slicing,
    reason = "the tile coordinates come from the same validated frame dimensions as tile_changed"
)]
fn fill_tile(dst: &mut Vec<u8>, src: &[u8], stride: usize, x: usize, y: usize, w: usize, h: usize) {
    let row_bytes = w * 4;
    dst.clear();
    dst.reserve(w * h * 4);
    for row in 0..h {
        let off = (y + row) * stride + x * 4;
        dst.extend_from_slice(&src[off..off + row_bytes]);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unchecked_time_subtraction
)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size frame fixtures"
)]
mod tests {
    use super::*;

    #[test]
    fn test_stream_engine_creation_and_mode_switch() {
        let mut engine = StreamEngine::new(1920, 1080, StreamingQualityMode::BalancedAdaptive);
        assert_eq!(engine.quality_mode, StreamingQualityMode::BalancedAdaptive);
        assert_eq!(engine.codec, VideoCodec::H264);

        engine.set_quality_mode(StreamingQualityMode::UltraText);
        assert_eq!(engine.quality_mode, StreamingQualityMode::UltraText);
        assert_eq!(engine.codec, VideoCodec::ZstdLossless);

        let metrics = engine.get_metrics();
        assert_eq!(metrics.current_mode, StreamingQualityMode::UltraText);
    }

    #[test]
    fn test_metrics_window_decays_when_idle() {
        let mut engine = StreamEngine::new(1920, 1080, StreamingQualityMode::BalancedAdaptive);

        // One 500 ms window with a frame and wire traffic.
        engine.record_network_bytes(125_000);
        engine.record_incoming_frame(64_000, 0.1, 1);
        std::thread::sleep(Duration::from_millis(600));
        engine.tick();
        let active = engine.get_metrics();
        assert!(active.network_kbps > 0, "wire bandwidth should be reported");
        assert!(active.fps > 0, "active window should report a frame rate");
        assert!(
            active.stream_fps > 0,
            "active window should report a decoded stream rate"
        );

        // A second idle window with no traffic decays both to zero.
        std::thread::sleep(Duration::from_millis(600));
        engine.tick();
        let idle = engine.get_metrics();
        assert_eq!(idle.network_kbps, 0);
        assert_eq!(idle.fps, 0);
        assert_eq!(
            idle.stream_fps, 0,
            "a stalled peer must read as 0 stream FPS"
        );
        assert_eq!(
            idle.frame_time_ms, 0.0,
            "frame time must decay once frames stop arriving"
        );
    }

    #[test]
    fn test_stream_fps_counts_decoded_frames_not_present_ticks() {
        let mut engine = StreamEngine::new(1920, 1080, StreamingQualityMode::BalancedAdaptive);

        // Record several decoded frames in quick succession inside one window.
        for _ in 0..12 {
            engine.record_incoming_frame(32_000, 0.1, 1);
        }
        // Inter-frame timing is populated as frames arrive, before any idle
        // decay applies.
        assert!(
            engine.get_metrics().frame_time_ms > 0.0,
            "inter-frame timing must be populated once frames arrive"
        );
        std::thread::sleep(Duration::from_millis(600));
        engine.tick();
        let metrics = engine.get_metrics();
        assert!(
            metrics.stream_fps > 0,
            "decoded frames must drive stream_fps independently of presentation"
        );
        assert!(
            metrics.total_video_frames >= 12,
            "every recorded frame must be counted, got {}",
            metrics.total_video_frames
        );
    }

    #[test]
    fn process_frame_unchanged_frame_reports_no_dirty_tiles() {
        let mut engine = StreamEngine::new(128, 128, StreamingQualityMode::BalancedAdaptive);
        let frame = vec![17u8; 128 * 128 * 4];

        let output = engine.process_frame(&frame, &frame).expect("process frame");

        assert_eq!(output.dirty_tile_count, 0);
        assert_eq!(output.refined_tile_count, 0);
        assert_eq!(output.video_frames.len(), 0);
        assert_eq!(output.refinement_tiles.len(), 0);
        assert_eq!(output.total_encoded_bytes, 0);
    }

    #[test]
    fn process_frame_single_pixel_change_marks_one_tile() {
        let mut engine = StreamEngine::new(128, 128, StreamingQualityMode::BalancedAdaptive);
        let prev = vec![0u8; 128 * 128 * 4];
        let mut curr = prev.clone();
        let index = (10 * 128 + 10) * 4;
        curr[index] = 255;
        curr[index + 1] = 255;
        curr[index + 2] = 255;

        let output = engine.process_frame(&curr, &prev).expect("process frame");

        assert_eq!(output.dirty_tile_count, 1);
        assert_eq!(output.video_frames.len(), 1);
        assert_eq!(output.refinement_tiles.len(), 0);
    }

    #[test]
    fn process_frame_rejects_short_frame() {
        let mut engine = StreamEngine::new(128, 128, StreamingQualityMode::BalancedAdaptive);
        assert!(matches!(
            engine.process_frame(&[0u8; 16], &[]),
            Err(crate::tile_codec::TileCodecError::FrameSizeMismatch { .. })
        ));

        let full = vec![0u8; 128 * 128 * 4];
        assert!(matches!(
            engine.process_frame(&full, &[0u8; 16]),
            Err(crate::tile_codec::TileCodecError::FrameSizeMismatch { .. })
        ));
    }

    #[test]
    fn test_process_frame_settling_refinement() {
        let width = 128;
        let height = 128;
        let mut engine = StreamEngine::new(width, height, StreamingQualityMode::BalancedAdaptive);

        let frame1 = vec![0u8; (width * height * 4) as usize];
        let mut frame2 = vec![0u8; (width * height * 4) as usize];
        // Modify only pixels inside tile at (0, 0)
        for y in 0..64 {
            for x in 0..64 {
                let idx = (y * width as usize + x) * 4;
                frame2[idx] = 255;
            }
        }

        // Frame 1 -> Frame 2 (dirty tile at 0,0)
        let out1 = engine
            .process_frame(&frame2, &frame1)
            .expect("process frame");
        assert_eq!(out1.dirty_tile_count, 1);
        assert_eq!(out1.video_frames.len(), 1);
        assert_eq!(out1.refinement_tiles.len(), 0); // Not refined immediately in BalancedAdaptive

        // Advance simulated time: manually adjust the tile state to > 120ms ago
        if let Some(state) = engine.tile_states.get_mut(&(0, 0)) {
            state.last_modified = Instant::now()
                .checked_sub(Duration::from_millis(150))
                .unwrap_or_else(Instant::now);
        }

        // Stationary frame (frame2 identical to frame2)
        let out2 = engine
            .process_frame(&frame2, &frame2)
            .expect("process frame");
        assert_eq!(out2.dirty_tile_count, 0);
        assert_eq!(out2.refined_tile_count, 1);
        assert_eq!(out2.refinement_tiles.len(), 1); // 120ms settle triggered lossless text refinement!
        assert_eq!(out2.refinement_tiles[0].x, 0);
        assert_eq!(out2.refinement_tiles[0].y, 0);
    }
}
