//! Operating-point ladder construction and safe starting mode selection.

use super::{Capabilities, Codec, Intent, Mode};

#[derive(Debug, Clone, Copy)]
struct Profile {
    cq: u8,
    bitrate_cap_bps: u32,
}

const fn profile(intent: Intent) -> Profile {
    match intent {
        Intent::Saver => Profile {
            cq: 72,
            bitrate_cap_bps: 4_000_000,
        },
        Intent::Balanced => Profile {
            cq: 84,
            bitrate_cap_bps: 8_000_000,
        },
        Intent::Quality => Profile {
            cq: 84,
            bitrate_cap_bps: 20_000_000,
        },
        Intent::Latency => Profile {
            cq: 72,
            bitrate_cap_bps: 8_000_000,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Resolution {
    width: u16,
    height: u16,
}

const R_1440: Resolution = Resolution {
    width: 2560,
    height: 1440,
};
const R_1080: Resolution = Resolution {
    width: 1920,
    height: 1080,
};
const R_720: Resolution = Resolution {
    width: 1280,
    height: 720,
};
const R_540: Resolution = Resolution {
    width: 960,
    height: 540,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModeSpec {
    width: u16,
    height: u16,
    fps: u16,
}

fn push_spec(specs: &mut Vec<ModeSpec>, resolution: Resolution, fps: u16, display_hz: u16) {
    let fps = fps.min(display_hz);
    if fps < 30 {
        return;
    }
    if specs.iter().any(|spec| {
        spec.width == resolution.width && spec.height == resolution.height && spec.fps == fps
    }) {
        return;
    }
    specs.push(ModeSpec {
        width: resolution.width,
        height: resolution.height,
        fps,
    });
}

/// Builds the intent ladder. Order is best to worst; a down-step moves toward
/// the end, an upward move toward the front. The order encodes the intent's
/// trade-off between sharpness, motion, and bandwidth.
fn mode_specs(intent: Intent, display_hz: u16, host_max_fps: Option<u16>) -> Vec<ModeSpec> {
    // The screen's refresh is the ceiling only when the host can produce it.
    // A 120 Hz viewer on a host whose output runs at 60 would otherwise ask for
    // frames that never arrive, and every one of them would be a late frame.
    let display_hz = effective_hz(display_hz, host_max_fps);
    let resolutions: &[Resolution] = match intent {
        Intent::Quality => &[R_1440, R_1080, R_720],
        Intent::Balanced | Intent::Latency => &[R_1080, R_720, R_540],
        Intent::Saver => &[R_720, R_540],
    };
    let mut frame_rates = vec![60, 30];
    if intent == Intent::Latency && display_hz > 60 {
        frame_rates.push(display_hz);
    }
    let mut specs = Vec::new();
    for resolution in resolutions {
        for &fps in &frame_rates {
            // Latency keeps the 60/display-rate modes before dropping to
            // 30 fps; 1080p30 is not a useful latency fallback.
            if intent == Intent::Latency && *resolution == R_1080 && fps == 30 {
                continue;
            }
            push_spec(&mut specs, *resolution, fps, display_hz);
        }
    }
    // Down-steps must always reduce decode cost. Without this, a resolution
    // step could silently double the frame rate (for example 1080p30 ->
    // 720p60) and make a decoder backlog worse. Cost is pixels times frames;
    // the intent only breaks equal-cost ties (resolution for desktop intents,
    // frame rate for Latency).
    specs.sort_by(|left, right| {
        let left_cost = u64::from(left.width) * u64::from(left.height) * u64::from(left.fps);
        let right_cost = u64::from(right.width) * u64::from(right.height) * u64::from(right.fps);
        let by_cost = right_cost.cmp(&left_cost);
        if by_cost != std::cmp::Ordering::Equal {
            return by_cost;
        }
        if intent == Intent::Latency {
            right
                .fps
                .cmp(&left.fps)
                .then_with(|| right.width.cmp(&left.width))
        } else {
            right
                .width
                .cmp(&left.width)
                .then_with(|| right.fps.cmp(&left.fps))
        }
    });
    specs
}

/// The frame rate both ends can actually do: the screen's refresh, capped by
/// what the host said it can produce.
fn effective_hz(display_hz: u16, host_max_fps: Option<u16>) -> u16 {
    let display_hz = display_hz.clamp(30, 120);
    match host_max_fps {
        Some(host) if host > 0 => display_hz.min(host.clamp(30, 120)),
        _ => display_hz,
    }
}

fn supported_codec(
    capabilities: &Capabilities,
    width: u16,
    height: u16,
    fps: u16,
) -> Option<Codec> {
    if capabilities
        .hevc
        .is_some_and(|capability| capability.supports(width, height, fps))
    {
        Some(Codec::Hevc)
    } else if capabilities
        .h264
        .is_some_and(|capability| capability.supports(width, height, fps))
    {
        Some(Codec::H264)
    } else {
        None
    }
}

fn bitrate_cap_for(profile_cap_bps: u32, width: u16, height: u16) -> u32 {
    // A 1440p desktop needs more bits than 1080p for the same CQ target. The
    // host's ABR can still lower the target below this ceiling on a weak path.
    if width >= R_1440.width && height >= R_1440.height {
        profile_cap_bps.saturating_mul(3) / 2
    } else {
        profile_cap_bps
    }
}

pub(super) fn build_ladder(
    capabilities: &Capabilities,
    intent: Intent,
    host_max_fps: Option<u16>,
) -> Vec<Mode> {
    let profile = profile(intent);
    let mut ladder = Vec::new();
    for spec in mode_specs(intent, capabilities.display_hz, host_max_fps) {
        if let Some(codec) = supported_codec(capabilities, spec.width, spec.height, spec.fps) {
            ladder.push(Mode {
                width: spec.width,
                height: spec.height,
                fps: spec.fps,
                codec,
                cq: profile.cq,
                bitrate_cap_bps: bitrate_cap_for(profile.bitrate_cap_bps, spec.width, spec.height),
            });
        }
    }
    ladder
}

pub(super) fn safe_start(
    ladder: &[Mode],
    intent: Intent,
    display_hz: u16,
    host_max_fps: Option<u16>,
) -> usize {
    let (max_width, target_fps) = match intent {
        Intent::Saver => (R_720.width, 60),
        // Quality starts at 1440p30 so a capable device gets the sharper
        // desktop immediately; clean samples then climb to 1440p60. Balanced
        // and Latency keep the safer 1080p60 start.
        Intent::Quality => (R_1440.width, 30),
        Intent::Balanced | Intent::Latency => (R_1080.width, 60),
    };
    let target_fps = target_fps.min(effective_hz(display_hz, host_max_fps));
    // Balanced is a desktop intent, so it starts at the sharpest mode within
    // its resolution cap even when that mode cannot reach the target frame
    // rate: 1080p30 reads better than 720p60 for text. Latency is a game
    // intent and takes the frame rate instead, which is why it skips 1080p30
    // when the ladder is built.
    if intent == Intent::Balanced {
        return ladder
            .iter()
            .position(|mode| mode.width <= max_width)
            .unwrap_or(0);
    }
    ladder
        .iter()
        .position(|mode| mode.width <= max_width && mode.fps == target_fps)
        .or_else(|| {
            ladder
                .iter()
                .position(|mode| mode.width <= max_width && mode.fps <= target_fps)
        })
        .unwrap_or(0)
}
