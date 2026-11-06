//! What the viewer knows about the link, ported from the Tauri client so a
//! shell shows the same numbers.
//!
//! Two kinds of sample feed it:
//!
//! - `pong` answers a `ping` the clock task sends every 250 ms (the stall
//!   window's half, plan 18), which gives RTT and the clock offset between the
//!   two machines;
//! - `timing` reports when the host captured and sent a frame, which is
//!   matched against the moment the viewer received that frame to give encode
//!   time, network transit and capture age.
//!
//! Timing samples can arrive before their frame, so they wait in a small
//! pending table. Receipts are only recorded for OYN2 frames: a TCP session has
//! no frame timestamp to match and reports RTT only, exactly as the Tauri
//! client does today.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use oyna_protocol::TimingSample;
use serde::{Deserialize, Serialize};

const METRIC_WINDOW: usize = 256;
const LOSS_WINDOW: usize = 64;

/// Media path efficiency counters and pipeline latencies (04-M7 / D11).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaPathStats {
    /// Bytes of pixel data copied on the CPU (0 on zero-copy hardware paths).
    pub cpu_pixel_bytes: u64,
    /// Number of GPU texture copies performed (e.g. 1 on flip-model/MPO composition).
    pub gpu_copies: u64,
    /// Number of blocking waits on the render/display pipeline (0 on waitable swapchains).
    pub blocking_waits: u64,
    /// Total encoded bitstream bytes processed.
    pub bitstream_bytes: u64,
    /// Total allocations made during streaming.
    pub allocations: u64,
    /// Number of frames currently queued waiting for presentation.
    pub frames_waiting_for_present: u32,
    /// Number of frames dropped before presentation.
    pub dropped_frames: u64,
    /// Count of audio buffer underruns.
    pub audio_underruns: u64,
    /// Hardware decode latency in milliseconds.
    pub decode_ms: f64,
    /// Display presentation latency in milliseconds.
    pub present_latency_ms: f64,
    /// Presentation jitter in milliseconds.
    pub present_jitter_ms: f64,
    /// Presentation gap count (intervals exceeding 1.5x expected frame time).
    pub presentation_gaps: u64,
}

/// The viewer's own monotonic clock, the one `ping` timestamps use.
#[derive(Debug)]
pub(crate) struct ClientClock {
    origin: Instant,
}

impl ClientClock {
    pub(crate) fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }

    pub(crate) fn now_us(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

/// A snaphot of the session's link statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_field_names)]
pub struct StreamMetricsSnapshot {
    /// Latest round-trip time in milliseconds.
    pub rtt_ms: f64,
    /// Latest capture-to-send time reported by the host.
    pub encode_ms: f64,
    /// Latest host-to-viewer transit time.
    pub transit_ms: f64,
    /// Latest capture-to-viewer age.
    pub capture_age_ms: f64,
    /// p95 of the RTT samples still in the window.
    pub rtt_p95_ms: f64,
    /// p95 of the encode samples.
    pub encode_p95_ms: f64,
    /// p95 of the transit samples.
    pub transit_p95_ms: f64,
    /// p95 of the capture-age samples.
    pub capture_age_p95_ms: f64,
    /// Aggregate packet loss since the session opened, in percent.
    pub packet_loss_pct: f64,
    /// p95 of the per-report loss percentages: short bursts the average hides.
    pub packet_loss_p95_pct: f64,
    /// `pong` replies seen, i.e. how many pings completed.
    pub pongs: u64,
    /// Whether the TLS session resumed via a session ticket (Phase 2 D8).
    pub tls_resumed: bool,
    /// Connection setup time in milliseconds from TCP start to handshake/hello completion (Phase 2 D8).
    pub connect_duration_ms: u32,
    /// Hardware media pipeline counters and efficiency stats (Phase 2 D11 / 04-M7).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_path: Option<MediaPathStats>,
}

fn push_metric(window: &mut VecDeque<u32>, value: u32) {
    if window.len() == METRIC_WINDOW {
        window.pop_front();
    }
    window.push_back(value);
}

fn p95_of(values: &VecDeque<u32>) -> u32 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u32> = values.iter().copied().collect();
    sorted.sort_unstable();
    sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]
}

#[derive(Debug, Default)]
pub(crate) struct StreamMetrics {
    offset_us: i64,
    rtt_us: u64,
    best_rtt_us: u64,
    /// A clock offset exists. A zero-microsecond pong is still a measurement:
    /// on loopback the round trip can be below the clock's resolution, and the
    /// `best_rtt_us == 0` sentinel would then never clear.
    have_pong: bool,
    encode_us: u32,
    transit_us: u32,
    capture_age_us: u32,
    pending: HashMap<u32, TimingSample>,
    recent_receipts: HashMap<u32, u64>,
    rtt_samples: VecDeque<u32>,
    encode_samples: VecDeque<u32>,
    transit_samples: VecDeque<u32>,
    capture_age_samples: VecDeque<u32>,
    received_packets: u64,
    lost_packets: u64,
    loss_samples_centipercent: VecDeque<u32>,
    pongs: u64,
    pub(crate) tls_resumed: bool,
    pub(crate) connect_duration_ms: u32,
    pub(crate) media_path: Option<MediaPathStats>,
}

impl StreamMetrics {
    /// Update the latest media path efficiency counters.
    pub(crate) fn update_media_path(&mut self, stats: MediaPathStats) {
        self.media_path = Some(stats);
    }

    /// One `pong`: RTT for this ping, and a clock offset from the best one.
    pub(crate) fn record_pong(
        &mut self,
        client_send_us: u64,
        host_recv_us: u64,
        host_send_us: u64,
        client_recv_us: u64,
    ) {
        let rtt_us = client_recv_us.saturating_sub(client_send_us);
        self.rtt_us = rtt_us;
        self.have_pong = true;
        self.pongs = self.pongs.saturating_add(1);
        push_metric(
            &mut self.rtt_samples,
            u32::try_from(rtt_us).unwrap_or(u32::MAX),
        );
        if self.best_rtt_us == 0 || rtt_us <= self.best_rtt_us {
            self.best_rtt_us = rtt_us;
            let host_span = i128::from(host_recv_us) - i128::from(client_send_us);
            let client_span = i128::from(host_send_us) - i128::from(client_recv_us);
            let offset = i128::midpoint(host_span, client_span);
            self.offset_us = i64::try_from(offset).unwrap_or(0);
        }
    }

    /// One OYN2 receiver report. The transport resets its counters per call, so
    /// the aggregate loss ratio is accumulated here.
    pub(crate) fn record_receiver_report(&mut self, received_packets: u32, lost_packets: u32) {
        let received = u64::from(received_packets);
        let lost = u64::from(lost_packets);
        self.received_packets = self.received_packets.saturating_add(received);
        self.lost_packets = self.lost_packets.saturating_add(lost);
        let total = received.saturating_add(lost);
        let centipercent = lost
            .saturating_mul(10_000)
            .checked_div(total)
            .map_or(0, |value| u32::try_from(value).unwrap_or(u32::MAX));
        if self.loss_samples_centipercent.len() == LOSS_WINDOW {
            self.loss_samples_centipercent.pop_front();
        }
        self.loss_samples_centipercent.push_back(centipercent);
    }

    /// One host timing report, matched now or when its receipt arrives.
    pub(crate) fn record_timing(&mut self, sample: TimingSample) {
        if let Some(receipt_us) = self.recent_receipts.get(&sample.pts_us).copied() {
            self.compute(sample, receipt_us);
        } else {
            self.pending.insert(sample.pts_us, sample);
            while self.pending.len() > 16 {
                if let Some(key) = self.pending.keys().next().copied() {
                    self.pending.remove(&key);
                }
            }
        }
    }

    /// One OYN2 frame handed to the reorderer.
    pub(crate) fn record_receipt(&mut self, pts_us: u32, receipt_us: u64) {
        self.recent_receipts.insert(pts_us, receipt_us);
        while self.recent_receipts.len() > 256 {
            if let Some(key) = self.recent_receipts.keys().next().copied() {
                self.recent_receipts.remove(&key);
            }
        }
        if let Some(sample) = self.pending.remove(&pts_us) {
            self.compute(sample, receipt_us);
        }
    }

    #[allow(clippy::cast_possible_wrap)]
    fn compute(&mut self, sample: TimingSample, receipt_us: u64) {
        if !self.have_pong {
            // Without a pong there is no clock offset, so every derived time
            // would be wrong; wait for the next sample.
            return;
        }
        let send_client_us = i128::from(sample.send_host_us) - i128::from(self.offset_us);
        let capture_client_us = i128::from(sample.capture_host_us) - i128::from(self.offset_us);
        let receipt = i128::from(receipt_us);
        // The clock offset is only known to within half a round trip, so on a
        // link whose transit is shorter than that (loopback, or a busy local
        // host) a sample can arrive "before" it was sent. Clamp rather than
        // discard it: the encode time and capture age are still useful, and a
        // negative transit is a measurement artefact, not data.
        self.transit_us = u32::try_from((receipt - send_client_us).max(0)).unwrap_or(u32::MAX);
        self.capture_age_us =
            u32::try_from((receipt - capture_client_us).max(0)).unwrap_or(u32::MAX);
        self.encode_us = u32::try_from(sample.send_host_us.saturating_sub(sample.capture_host_us))
            .unwrap_or(u32::MAX);
        push_metric(&mut self.transit_samples, self.transit_us);
        push_metric(&mut self.capture_age_samples, self.capture_age_us);
        push_metric(&mut self.encode_samples, self.encode_us);
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn snapshot(&self) -> StreamMetricsSnapshot {
        let total_packets = self.received_packets.saturating_add(self.lost_packets);
        let packet_loss_pct = if total_packets == 0 {
            0.0
        } else {
            self.lost_packets as f64 * 100.0 / total_packets as f64
        };
        let packet_loss_p95_pct = f64::from(p95_of(&self.loss_samples_centipercent)) / 100.0;
        StreamMetricsSnapshot {
            rtt_ms: self.rtt_us as f64 / 1_000.0,
            encode_ms: f64::from(self.encode_us) / 1_000.0,
            transit_ms: f64::from(self.transit_us) / 1_000.0,
            capture_age_ms: f64::from(self.capture_age_us) / 1_000.0,
            rtt_p95_ms: f64::from(p95_of(&self.rtt_samples)) / 1_000.0,
            encode_p95_ms: f64::from(p95_of(&self.encode_samples)) / 1_000.0,
            transit_p95_ms: f64::from(p95_of(&self.transit_samples)) / 1_000.0,
            capture_age_p95_ms: f64::from(p95_of(&self.capture_age_samples)) / 1_000.0,
            packet_loss_pct,
            packet_loss_p95_pct,
            pongs: self.pongs,
            tls_resumed: self.tls_resumed,
            connect_duration_ms: self.connect_duration_ms,
            media_path: self.media_path,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn p95_takes_the_nearest_rank_and_ignores_an_empty_window() {
        assert_eq!(p95_of(&VecDeque::new()), 0);
        let window: VecDeque<u32> = (0..100).collect();
        assert_eq!(p95_of(&window), 95);
        assert_eq!(p95_of(&VecDeque::from(vec![4])), 4);
    }

    #[test]
    fn a_pong_gives_rtt_and_an_offset_and_counts_the_ping() {
        let mut metrics = StreamMetrics::default();
        // Host clock runs 1 s ahead of the viewer; both directions take 5 ms.
        metrics.record_pong(1_000_000, 2_005_000, 2_005_000, 1_010_000);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.pongs, 1);
        assert!((snapshot.rtt_ms - 10.0).abs() < f64::EPSILON);
        assert_eq!(metrics.offset_us, 1_000_000);
    }

    #[test]
    fn a_timing_sample_before_its_receipt_is_computed_when_the_frame_arrives() {
        let mut metrics = StreamMetrics::default();
        // Host clock is 50 ms ahead; a 2 ms round trip.
        metrics.record_pong(100_000, 151_000, 151_000, 102_000);
        assert_eq!(metrics.offset_us, 50_000);
        // Capture at host 100 ms, send at host 102 ms.
        metrics.record_timing(TimingSample {
            pts_us: 7,
            capture_host_us: 100_000,
            send_host_us: 102_000,
            encode_us: 2_000,
        });
        assert_eq!(metrics.snapshot().transit_ms, 0.0, "waiting for the frame");
        // The viewer receives it at 60 ms on its own clock.
        metrics.record_receipt(7, 60_000);
        let snapshot = metrics.snapshot();
        assert!((snapshot.transit_ms - 8.0).abs() < 1e-9);
        assert!((snapshot.capture_age_ms - 10.0).abs() < 1e-9);
        assert!((snapshot.encode_ms - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_transit_shorter_than_the_offset_error_is_clamped_not_discarded() {
        let mut metrics = StreamMetrics::default();
        metrics.record_pong(100_000, 151_000, 151_000, 102_000);
        metrics.record_timing(TimingSample {
            pts_us: 1,
            capture_host_us: 100_000,
            send_host_us: 102_000,
            encode_us: 2_000,
        });
        // Two milliseconds "before" the host sent it: the offset is only known
        // to half a round trip, so loopback samples do this.
        metrics.record_receipt(1, 50_000);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.transit_ms, 0.0);
        assert!(
            (snapshot.encode_ms - 2.0).abs() < 1e-9,
            "encode time survives"
        );
    }

    #[test]
    fn receiver_reports_accumulate_the_aggregate_and_the_burst_p95() {
        let mut metrics = StreamMetrics::default();
        metrics.record_receiver_report(90, 10);
        metrics.record_receiver_report(99, 1);
        let snapshot = metrics.snapshot();
        assert!((snapshot.packet_loss_pct - 5.5).abs() < 1e-9);
        assert!((snapshot.packet_loss_p95_pct - 10.0).abs() < 1e-9);
    }
}
