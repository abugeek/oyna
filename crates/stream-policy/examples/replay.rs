//! Replays recorded measurements through the shared policy.
//!
//! Usage:
//! `cargo run -p orchardpane-policy --example replay -- crates/stream-policy/traces/balanced-1080p60.json`
//!
//! A trace is a JSON document with one or more scenarios. Each scenario has
//! runtime capabilities, an intent, and a sequence of one-second samples. The
//! tool prints every mode change with its reason, so an Apple trace and an
//! Android trace can be compared on the same policy code.

use std::fs;

use oyna_policy::{
    Capabilities, Codec, CodecCapability, Intent, Measurements, Mode, Policy, Reason, Thermal,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Trace {
    scenarios: Vec<Scenario>,
}

#[derive(Debug, Deserialize)]
struct Scenario {
    name: String,
    capabilities: Caps,
    intent: String,
    samples: Vec<Sample>,
}

#[derive(Debug, Deserialize)]
struct Caps {
    display_hz: u16,
    #[serde(default)]
    h264: Option<Cap>,
    #[serde(default)]
    hevc: Option<Cap>,
}

#[derive(Debug, Deserialize)]
struct Cap {
    #[serde(default = "default_true")]
    hardware: bool,
    max_width: u16,
    max_height: u16,
    max_fps: u16,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct Sample {
    now_ms: u64,
    #[serde(default)]
    decode_p50_ms: u32,
    #[serde(default)]
    decode_p95_ms: u32,
    #[serde(default)]
    arrived_fps: u16,
    #[serde(default)]
    presented_fps: u16,
    #[serde(default)]
    dropped_frames: u32,
    #[serde(default)]
    late_frames: u32,
    #[serde(default)]
    decode_queue: u16,
    #[serde(default)]
    rtt_ms: u32,
    #[serde(default)]
    loss_ppm: u32,
    #[serde(default)]
    nack_ppm: u32,
    #[serde(default)]
    arrival_gap_p95_ms: u32,
    #[serde(default)]
    thermal: Option<String>,
    #[serde(default)]
    low_power: bool,
}

impl Cap {
    fn to_policy(&self) -> CodecCapability {
        CodecCapability {
            hardware: self.hardware,
            max_width: self.max_width,
            max_height: self.max_height,
            max_fps: self.max_fps,
        }
    }
}

impl Caps {
    fn to_policy(&self) -> Capabilities {
        Capabilities {
            display_hz: self.display_hz,
            h264: self.h264.as_ref().map(Cap::to_policy),
            hevc: self.hevc.as_ref().map(Cap::to_policy),
        }
    }
}

fn intent(name: &str) -> Option<Intent> {
    match name {
        "saver" => Some(Intent::Saver),
        "balanced" => Some(Intent::Balanced),
        "quality" => Some(Intent::Quality),
        "latency" => Some(Intent::Latency),
        _ => None,
    }
}

fn thermal(name: Option<&str>) -> Thermal {
    match name {
        Some("fair") => Thermal::Fair,
        Some("serious") => Thermal::Serious,
        Some("critical") => Thermal::Critical,
        _ => Thermal::Nominal,
    }
}

fn mode_summary(mode: Mode) -> String {
    let codec = match mode.codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
    };
    format!(
        "{}x{}@{} {} CQ{} {}kbps",
        mode.width,
        mode.height,
        mode.fps,
        codec,
        mode.cq,
        mode.bitrate_cap_bps / 1_000
    )
}

fn reason_label(reason: Reason) -> &'static str {
    match reason {
        Reason::DecodePressure => "decode",
        Reason::Thermal => "thermal",
        Reason::LowPower => "low-power",
        Reason::NetworkStress => "network",
        Reason::Recover => "recover",
        Reason::IntentChanged => "intent",
        Reason::CapabilitiesChanged => "capabilities",
        Reason::Hold => "hold",
    }
}

impl Sample {
    fn to_policy(&self) -> Measurements {
        Measurements {
            decode_p50_ms: self.decode_p50_ms,
            decode_p95_ms: self.decode_p95_ms,
            arrived_fps: self.arrived_fps,
            presented_fps: self.presented_fps,
            dropped_frames: self.dropped_frames,
            late_frames: self.late_frames,
            decode_queue: self.decode_queue,
            rtt_ms: self.rtt_ms,
            loss_ppm: self.loss_ppm,
            nack_ppm: self.nack_ppm,
            arrival_gap_p95_ms: self.arrival_gap_p95_ms,
            thermal: thermal(self.thermal.as_deref()),
            low_power: self.low_power,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "crates/stream-policy/traces/balanced-1080p60.json".to_owned());
    let trace: Trace = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for scenario in trace.scenarios {
        let Some(intent) = intent(&scenario.intent) else {
            return Err(format!("scenario {} has an invalid intent", scenario.name).into());
        };
        let mut policy = Policy::new(scenario.capabilities.to_policy(), intent)?;
        println!("== {} ==", scenario.name);
        println!("  t=0 initial {}", mode_summary(policy.mode()));
        for sample in scenario.samples {
            let decision = policy.update(&sample.to_policy(), sample.now_ms);
            if decision.changed {
                println!(
                    "  t={} {} {}",
                    sample.now_ms,
                    reason_label(decision.reason),
                    mode_summary(decision.mode)
                );
            }
        }
        println!("  final {}", mode_summary(policy.mode()));
    }
    Ok(())
}
