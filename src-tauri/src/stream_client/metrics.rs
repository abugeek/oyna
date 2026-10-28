use orchardpane_transport::latency::LatencySnapshot;
use orchardpane_transport::latency::LatencyWindow;
use orchardpane_transport::latency::Sampler;
use orchardpane_transport::latency::Stage;
use orchardpane_transport::latency::StagePercentiles;
use serde::Serialize;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamInfo {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub display_id: u32,
    pub point_width: f32,
    pub point_height: f32,
    /// Host ack byte 21: pointer events are in desktop points (Windows) rather
    /// than in video pixels (macOS).
    pub pointer_in_points: bool,
    pub codec: String,
    pub transport: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamMetricsSnapshot {
    pub rtt_ms: f64,
    pub encode_ms: f64,
    pub transit_ms: f64,
    pub capture_age_ms: f64,
    pub rtt_p95_ms: f64,
    pub encode_p95_ms: f64,
    pub transit_p95_ms: f64,
    pub capture_age_p95_ms: f64,
    /// Aggregate packet loss since this session opened, in percent.
    pub packet_loss_pct: f64,
    /// p95 of the per-report loss percentages, in percent. This exposes short
    /// bursts that an aggregate average would hide.
    pub packet_loss_p95_pct: f64,
    /// Per-stage percentiles for the last aggregation window. `source` is
    /// `"host"` for stages measured on the other machine (shown as estimates)
    /// and `"viewer"` for stages measured here.
    pub stages: Vec<StageSnapshot>,
    /// Length of the window these stage percentiles cover, in milliseconds.
    pub window_ms: u64,
}

/// One stage in the telemetry overlay. Names match
/// `docs/design/latency-budget.md` and the Swift/Kotlin implementations.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StageSnapshot {
    pub stage: &'static str,
    pub p50_us: u32,
    pub p95_us: u32,
    pub p99_us: u32,
    pub samples: u64,
    /// True when the clock domain differs from this viewer's.
    pub estimated: bool,
    pub source: &'static str,
}

impl StageSnapshot {
    pub(super) fn new(
        stage: Stage,
        values: StagePercentiles,
        source: &'static str,
        estimated: bool,
    ) -> Self {
        Self {
            stage: stage.name(),
            p50_us: values.p50_us,
            p95_us: values.p95_us,
            p99_us: values.p99_us,
            samples: values.samples,
            estimated,
            source,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TimingSample {
    pub(super) pts_us: u32,
    pub(super) capture_host_us: u64,
    pub(super) send_host_us: u64,
    /// Host per-frame stage durations when the payload carried them.
    pub(super) host_stages: Option<[u32; 3]>,
}

pub(super) const METRIC_WINDOW: usize = 256;
pub(super) const LOSS_WINDOW: usize = 64;

#[derive(Debug, Default)]
pub(super) struct StreamMetricsState {
    pub(super) offset_us: i64,
    pub(super) rtt_us: u64,
    pub(super) best_rtt_us: u64,
    pub(super) encode_us: u32,
    pub(super) transit_us: u32,
    pub(super) capture_age_us: u32,
    pub(super) pending: HashMap<u32, TimingSample>,
    pub(super) recent_receipts: HashMap<u32, u64>,
    pub(super) rtt_samples: VecDeque<u32>,
    pub(super) encode_samples: VecDeque<u32>,
    pub(super) transit_samples: VecDeque<u32>,
    pub(super) capture_age_samples: VecDeque<u32>,
    pub(super) received_packets: u64,
    pub(super) lost_packets: u64,
    pub(super) loss_samples_centipercent: VecDeque<u32>,
    /// Viewer-side stages (recv, reassemble, decode, present), rotated when
    /// the UI polls the snapshot.
    pub(super) stages: LatencyWindow,
    /// Last one-second window published by the host in a timing packet.
    pub(super) host_window: LatencySnapshot,
    /// Decides which frames get the (allocating) tracing event.
    pub(super) sampler: Sampler,
}

pub(super) fn push_metric(window: &mut VecDeque<u32>, value: u32) {
    if window.len() == METRIC_WINDOW {
        window.pop_front();
    }
    window.push_back(value);
}

pub(super) fn p95_of(values: &VecDeque<u32>) -> u32 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u32> = values.iter().copied().collect();
    sorted.sort_unstable();
    sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]
}

impl StreamMetricsState {
    pub(super) fn record_pong(
        &mut self,
        client_send_us: u64,
        host_recv_us: u64,
        host_send_us: u64,
        client_recv_us: u64,
    ) {
        let rtt_us = client_recv_us.saturating_sub(client_send_us);
        self.rtt_us = rtt_us;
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

    /// Records one receiver interval. The transport report resets per call, so
    /// the aggregate loss ratio is accumulated here for the overlay.
    pub(super) fn record_receiver_report(&mut self, received_packets: u32, lost_packets: u32) {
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

    pub(super) fn record_timing(&mut self, sample: TimingSample) {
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

    pub(super) fn record_receipt(&mut self, pts_us: u32, receipt_us: u64) {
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

    /// Records one viewer-measured stage duration for the current window.
    pub(super) fn record_viewer_stage(&mut self, stage: Stage, micros: u32) {
        self.stages.record(stage, micros);
    }

    /// Replaces the host window with the one-second percentiles the host sent.
    pub(super) fn record_host_window(&mut self, stages: [StagePercentiles; 3], samples: u64) {
        let mut snapshot = LatencySnapshot {
            window_ms: 1_000,
            ..LatencySnapshot::default()
        };
        for (stage, values) in [Stage::Capture, Stage::Encode, Stage::Send]
            .into_iter()
            .zip(stages)
        {
            if let Some(slot) = snapshot.stages.get_mut(stage.index()) {
                *slot = StagePercentiles { samples, ..values };
            }
        }
        self.host_window = snapshot;
    }

    pub(super) fn compute(&mut self, sample: TimingSample, receipt_us: u64) {
        if self.best_rtt_us == 0 {
            return;
        }
        let send_client_us = i128::from(sample.send_host_us) - i128::from(self.offset_us);
        let capture_client_us = i128::from(sample.capture_host_us) - i128::from(self.offset_us);
        let receipt = i128::from(receipt_us);
        if receipt < send_client_us {
            return;
        }
        self.transit_us = u32::try_from(receipt - send_client_us).unwrap_or(u32::MAX);
        self.capture_age_us =
            u32::try_from((receipt - capture_client_us).max(0)).unwrap_or(u32::MAX);
        self.encode_us = sample.host_stages.map_or_else(
            || {
                u32::try_from(sample.send_host_us.saturating_sub(sample.capture_host_us))
                    .unwrap_or(u32::MAX)
            },
            |stages| stages[1],
        );
        push_metric(&mut self.transit_samples, self.transit_us);
        push_metric(&mut self.capture_age_samples, self.capture_age_us);
        push_metric(&mut self.encode_samples, self.encode_us);
        if self.sampler.should_sample() {
            tracing::debug!(
                target: "orchardpane::latency",
                pts_us = sample.pts_us,
                capture_us = sample.host_stages.map_or(0, |stages| stages[0]),
                encode_us = self.encode_us,
                send_us = sample.host_stages.map_or(0, |stages| stages[2]),
                transit_us = self.transit_us,
                "viewer frame stages"
            );
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "metrics intentionally convert integers to floating point"
    )]
    pub(super) fn snapshot(&mut self) -> StreamMetricsSnapshot {
        let total_packets = self.received_packets.saturating_add(self.lost_packets);
        let packet_loss_pct = if total_packets == 0 {
            0.0
        } else {
            self.lost_packets as f64 * 100.0 / total_packets as f64
        };
        let packet_loss_p95_pct = f64::from(p95_of(&self.loss_samples_centipercent)) / 100.0;
        let local = self.stages.take_snapshot(1_000);
        let host =
            |stage: Stage| StageSnapshot::new(stage, self.host_window.stage(stage), "host", true);
        let viewer = |stage: Stage| StageSnapshot::new(stage, local.stage(stage), "viewer", false);
        let stages = vec![
            host(Stage::Capture),
            host(Stage::Encode),
            host(Stage::Send),
            viewer(Stage::Recv),
            viewer(Stage::Reassemble),
            viewer(Stage::Decode),
            viewer(Stage::Present),
        ];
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
            stages,
            window_ms: 1_000,
        }
    }
}

pub(super) type MetricsHandle = Arc<StdMutex<StreamMetricsState>>;
