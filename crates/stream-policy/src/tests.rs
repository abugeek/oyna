#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{
    Capabilities, Codec, CodecCapability, Decision, Intent, Measurements, Mode, Policy,
    PolicyError, Reason, Thermal,
};

fn caps(display_hz: u16) -> Capabilities {
    Capabilities {
        display_hz,
        h264: Some(CodecCapability {
            hardware: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        }),
        hevc: Some(CodecCapability {
            hardware: true,
            max_width: 2560,
            max_height: 1440,
            max_fps: 60,
        }),
    }
}

/// A device whose decoders keep up with `decoder_fps`, on a screen at
/// `display_hz`. The plain `caps` helper caps both decoders at 60, which is
/// what a 120 Hz test must not inherit.
fn caps_hz(display_hz: u16, decoder_fps: u16) -> Capabilities {
    Capabilities {
        display_hz,
        h264: Some(CodecCapability {
            hardware: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: decoder_fps,
        }),
        hevc: Some(CodecCapability {
            hardware: true,
            max_width: 2560,
            max_height: 1440,
            max_fps: decoder_fps,
        }),
    }
}

fn good() -> Measurements {
    Measurements {
        decode_p95_ms: 5,
        ..Measurements::default()
    }
}

fn stressed() -> Measurements {
    Measurements {
        decode_p50_ms: 30,
        decode_p95_ms: 30,
        ..Measurements::default()
    }
}

fn feed_good(policy: &mut Policy, mut now: u64, samples: u32) -> (u64, Decision) {
    let mut last = policy.update(&good(), now);
    for _ in 1..samples {
        now += 1_000;
        last = policy.update(&good(), now);
    }
    (now, last)
}

/// A policy whose warm-up window has already elapsed.
///
/// Steady-state tests are about how the policy reacts to measurements, not
/// about the warm-up, so they start past [`super::SETTLE_MS`] instead of
/// spending their first samples inside it.
fn settled(capabilities: Capabilities, intent: Intent) -> Policy {
    let mut policy = Policy::new(capabilities, intent).unwrap();
    policy.settled = true;
    policy.settle_until_ms = 0;
    policy
}

#[test]
fn a_1080p30_decoder_still_gets_sixty_fps_at_720p() {
    // The shape a Snapdragon 662 reports: the vendor caps the hardware
    // decoder at 244800 macroblocks per second, which is exactly 1080p30
    // and comfortably 720p60. Comparing frame rate against `max_fps`
    // globally threw every 60 fps mode away, so the client could not stream
    // at 60 fps at any resolution.
    let capability = CodecCapability {
        hardware: true,
        max_width: 1920,
        max_height: 1080,
        max_fps: 30,
    };
    assert!(capability.supports(1920, 1080, 30));
    assert!(
        !capability.supports(1920, 1080, 60),
        "1080p60 is over budget"
    );
    assert!(capability.supports(1280, 720, 60), "720p60 fits the budget");
    assert!(capability.supports(960, 540, 60));
    assert!(!capability.supports(2560, 1440, 30), "1440p is too large");
    assert!(
        !capability.supports(1280, 720, 120),
        "720p120 is over budget"
    );
}

#[test]
fn a_1080p60_decoder_keeps_1080p60() {
    let capability = CodecCapability {
        hardware: true,
        max_width: 1920,
        max_height: 1080,
        max_fps: 60,
    };
    assert!(capability.supports(1920, 1080, 60));
    assert!(capability.supports(1280, 720, 60));
}

#[test]
fn a_software_decoder_is_never_offered() {
    let capability = CodecCapability {
        hardware: false,
        max_width: 1920,
        max_height: 1080,
        max_fps: 60,
    };
    assert!(!capability.supports(1280, 720, 30));
}

#[test]
fn balanced_starts_at_1080p60_with_the_intent_cap() {
    let policy = settled(caps(60), Intent::Balanced);
    let mode = policy.mode();
    assert_eq!((mode.width, mode.height, mode.fps), (1920, 1080, 60));
    assert_eq!(mode.codec, Codec::Hevc);
    assert_eq!(mode.cq, 84);
    assert_eq!(mode.bitrate_cap_bps, 8_000_000);
}

#[test]
fn quality_climbs_to_1440p60_after_clean_samples() {
    let mut policy = settled(caps(60), Intent::Quality);
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().height, 1440);
    assert_eq!(policy.mode().fps, 30);
    assert_eq!(policy.mode().bitrate_cap_bps, 30_000_000);
    // Six clean samples is one rung; the tenth is not a second climb.
    let (_, decision) = feed_good(&mut policy, 1_000, 6);
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::Recover);
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().fps, 60);
    let (_, later) = feed_good(&mut policy, 7_000, 4);
    assert!(
        !later.changed,
        "a second rung needs another six clean samples"
    );
}

#[test]
fn ladder_cost_is_monotonic_for_every_intent() {
    for intent in [
        Intent::Saver,
        Intent::Balanced,
        Intent::Quality,
        Intent::Latency,
    ] {
        let ladder = crate::ladder::build_ladder(&caps(60), intent, None);
        let costs: Vec<u64> = ladder
            .iter()
            .map(|mode| u64::from(mode.width) * u64::from(mode.height) * u64::from(mode.fps))
            .collect();
        assert!(
            costs.windows(2).all(|pair| pair[0] >= pair[1]),
            "{intent:?} ladder is not cost-monotonic: {costs:?}"
        );
    }
}

#[test]
fn asynchronous_decoder_uses_presentation_lag_not_latency() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let lagging = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        presented_fps: 40,
        ..good()
    };
    assert!(!policy.update(&lagging, 1_000).changed);
    assert!(!policy.update(&lagging, 2_000).changed);
    let decision = policy.update(&lagging, 3_000);
    assert!(decision.changed);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn sparse_desktop_arrivals_do_not_trigger_decode_pressure() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let sparse = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        arrived_fps: 12,
        presented_fps: 12,
        ..good()
    };
    for now in [1_000, 2_000, 3_000, 4_000] {
        let decision = policy.update(&sparse, now);
        assert!(
            !decision.changed,
            "sparse arrivals at {now} ms stepped down"
        );
    }
    let burst = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        arrived_fps: 2,
        presented_fps: 1,
        ..good()
    };
    for now in [5_000, 6_000, 7_000] {
        let decision = policy.update(&burst, now);
        assert!(!decision.changed, "2-fps burst at {now} ms stepped down");
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn a_cold_session_does_not_step_down_before_it_settles() {
    let mut policy = Policy::new(caps(60), Intent::Balanced).unwrap();
    assert_eq!(policy.mode().width, 1920);
    // A session starts with an empty jitter buffer and a cold decoder, so
    // the first samples always present far below the target. That is not
    // evidence about the mode.
    let warming = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        presented_fps: 4,
        dropped_frames: 9,
        ..good()
    };
    for now in [1_000, 2_000, 3_000] {
        let decision = policy.update(&warming, now);
        assert!(!decision.changed, "warm-up sample at {now} ms stepped down");
        assert_eq!(decision.reason, Reason::Hold);
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
    // Once the window has elapsed the same measurements do count.
    assert!(!policy.update(&warming, 4_000).changed);
    let decision = policy.update(&warming, 5_000);
    assert!(decision.changed);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn a_mode_change_restarts_the_settle_window() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let lagging = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        presented_fps: 40,
        ..good()
    };
    assert!(!policy.update(&lagging, 1_000).changed);
    assert!(!policy.update(&lagging, 2_000).changed);
    // The dwell rule holds the change until 3 s after the last one.
    let decision = policy.update(&lagging, 3_000);
    assert!(decision.changed, "two stressed samples step down");
    let changed_at = 3_000;
    // The new mode gets its own warm-up: the decoder has to reconfigure and
    // the buffer has to refill, so the next samples must not step again.
    for now in [4_000, 5_000, 6_000] {
        let decision = policy.update(&lagging, now);
        assert!(
            !decision.changed,
            "sample at {now} ms stepped down inside the settle window opened at {changed_at} ms"
        );
    }
}

#[test]
fn a_late_arrival_does_not_cost_resolution() {
    let mut policy = settled(caps(60), Intent::Balanced);
    // The decoder is idle: no queue, no drops. Frames are simply arriving
    // late, which is what a congested 2.4 GHz channel does.
    let late = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        presented_fps: 26,
        arrival_gap_p95_ms: 300,
        ..good()
    };
    for now in [1_000, 2_000, 3_000, 4_000, 5_000, 6_000] {
        let decision = policy.update(&late, now);
        assert!(
            !decision.changed,
            "a late arrival at {now} ms stepped the mode down"
        );
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn a_decoder_backlog_still_steps_down_when_arrivals_are_late() {
    let mut policy = settled(caps(60), Intent::Balanced);
    // Late arrivals must not mask a decoder that genuinely cannot keep up:
    // the queue is the direct evidence, and it still counts.
    let backlogged = Measurements {
        decode_p50_ms: 0,
        decode_p95_ms: 0,
        presented_fps: 26,
        decode_queue: 20,
        arrival_gap_p95_ms: 300,
        ..good()
    };
    assert!(!policy.update(&backlogged, 1_000).changed);
    assert!(!policy.update(&backlogged, 2_000).changed);
    let decision = policy.update(&backlogged, 3_000);
    assert!(decision.changed);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn presentation_lag_steps_down_even_with_a_low_median() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let lagging = Measurements {
        decode_p50_ms: 10,
        decode_p95_ms: 25,
        presented_fps: 40,
        ..good()
    };
    assert!(!policy.update(&lagging, 1_000).changed);
    assert!(!policy.update(&lagging, 2_000).changed);
    let decision = policy.update(&lagging, 3_000);
    assert!(decision.changed);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn a_failed_higher_mode_is_not_retried_immediately() {
    let mut policy = settled(caps(60), Intent::Quality);
    let (mut now, _) = feed_good(&mut policy, 1_000, 10);
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().fps, 60);

    let overloaded = Measurements {
        decode_p50_ms: 25,
        decode_p95_ms: 25,
        ..good()
    };
    // One overloaded sample is a blip; the second consecutive one steps
    // back down (plan 11's two-sample rule).
    now += 1_000;
    assert!(!policy.update(&overloaded, now).changed);
    now += 1_000;
    let decision = policy.update(&overloaded, now);
    assert!(decision.changed);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);

    // The failed 1440p mode must stay blocked instead of being retried
    // every few seconds. The block is 30 s from the step down; 25 s of
    // clean samples must not lift it.
    for _ in 0..25 {
        now += 1_000;
        assert!(!policy.update(&good(), now).changed);
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn ipad_balanced_profile_holds_1080p60() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let measured = Measurements {
        decode_p95_ms: 13,
        ..good()
    };
    for step in 1..=20_u64 {
        assert!(!policy.update(&measured, step * 1_000).changed);
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn resume_at_blocks_an_immediate_climb_back() {
    let mode = Mode {
        width: 1920,
        height: 1080,
        fps: 30,
        codec: Codec::Hevc,
        cq: 84,
        bitrate_cap_bps: 8_000_000,
    };
    let mut policy = Policy::resume_at(caps(60), Intent::Balanced, mode, 0).unwrap();
    assert_eq!(policy.mode(), mode);
    for step in 1..=20_u64 {
        assert!(!policy.update(&good(), step * 1_000).changed);
    }
    assert_eq!(policy.mode(), mode);
}

#[test]
fn jitter_without_sustained_pressure_does_not_step_down() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let jittery = Measurements {
        decode_p50_ms: 10,
        decode_p95_ms: 25,
        ..good()
    };
    for step in 1..=20_u64 {
        assert!(!policy.update(&jittery, step * 1_000).changed);
    }
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn ipad_quality_profile_settles_at_1440p30() {
    let mut policy = settled(caps(60), Intent::Quality);
    let mut now = 0;
    // Ramp up with a decode time that is fast enough for each rung.
    for _ in 0..25 {
        now += 1_000;
        let decode = if policy.mode().width >= 2560 { 13 } else { 8 };
        let measured = Measurements {
            decode_p95_ms: decode,
            ..good()
        };
        let _ = policy.update(&measured, now);
    }
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().fps, 60);

    // The measured iPad decode time at 1440p60 is about 25 ms.
    for _ in 0..10 {
        now += 1_000;
        let measured = Measurements {
            decode_p50_ms: 25,
            decode_p95_ms: 25,
            ..good()
        };
        let _ = policy.update(&measured, now);
    }
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn decode_pressure_drops_frame_rate_before_resolution() {
    let mut policy = settled(caps(60), Intent::Balanced);
    assert!(!policy.update(&stressed(), 1_000).changed);
    assert!(!policy.update(&stressed(), 2_000).changed);
    let decision = policy.update(&stressed(), 3_000);
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::DecodePressure);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn latency_drops_resolution_before_frame_rate() {
    let mut policy = settled(caps(120), Intent::Latency);
    assert_eq!(policy.mode().fps, 60);
    policy.update(&stressed(), 1_000);
    policy.update(&stressed(), 2_000);
    let decision = policy.update(&stressed(), 3_000);
    assert!(decision.changed);
    // The intent is that a stressed game stream sheds pixels, never frame
    // rate. On a 120 Hz panel with no host cap the next cheaper rung is
    // 720p120 rather than 720p60, which still satisfies that: the frame
    // rate did not fall.
    assert!(policy.mode().width < 1920);
    assert!(
        policy.mode().fps >= 60,
        "a latency step down must not cost frame rate, got {} fps",
        policy.mode().fps
    );
}

#[test]
fn saver_drops_resolution_before_frame_rate() {
    let mut policy = settled(caps(60), Intent::Saver);
    assert_eq!(policy.mode().width, 1280);
    policy.update(&stressed(), 1_000);
    policy.update(&stressed(), 2_000);
    let decision = policy.update(&stressed(), 3_000);
    assert!(decision.changed);
    assert_eq!(policy.mode().width, 960);
    assert_eq!(policy.mode().fps, 60);
}

#[test]
fn thermal_pressure_drops_to_30_fps() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let hot = Measurements {
        thermal: Thermal::Serious,
        ..good()
    };
    assert!(!policy.update(&hot, 1_000).changed);
    let decision = policy.update(&hot, 3_000);
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::Thermal);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn low_power_is_reported_as_its_own_reason() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let low = Measurements {
        low_power: true,
        ..good()
    };
    assert!(!policy.update(&low, 1_000).changed);
    let decision = policy.update(&low, 3_000);
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::LowPower);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn network_stress_blocks_recovery_without_changing_resolution() {
    let mut policy = settled(caps(60), Intent::Quality);
    let lossy = Measurements {
        loss_ppm: 120_000,
        ..good()
    };
    for step in 1..=20_u64 {
        let decision = policy.update(&lossy, step * 1_000);
        assert!(!decision.changed);
        assert_eq!(decision.reason, Reason::NetworkStress);
    }
    assert_eq!(policy.mode().width, 2560);
    assert_eq!(policy.mode().fps, 30);
}

#[test]
fn updates_inside_the_sample_interval_are_ignored() {
    let mut policy = settled(caps(60), Intent::Balanced);
    assert!(!policy.update(&stressed(), 1_000).changed);
    assert!(!policy.update(&stressed(), 1_500).changed);
    assert!(!policy.update(&stressed(), 2_000).changed);
    assert!(!policy.update(&stressed(), 2_900).changed);
    let decision = policy.update(&stressed(), 3_000);
    assert!(decision.changed);
}

#[test]
fn hevc_is_preferred_when_it_supports_the_mode() {
    let policy = settled(caps(60), Intent::Balanced);
    assert_eq!(policy.mode().codec, Codec::Hevc);
}

#[test]
fn h264_is_used_when_hevc_cannot_decode_the_mode() {
    let mut capabilities = caps(60);
    capabilities.hevc = Some(CodecCapability {
        hardware: true,
        max_width: 1280,
        max_height: 720,
        max_fps: 60,
    });
    let policy = settled(capabilities, Intent::Balanced);
    assert_eq!(policy.mode().width, 1920);
    assert_eq!(policy.mode().codec, Codec::H264);
}

#[test]
fn changing_intent_rebuilds_to_its_safe_start() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let decision = policy.set_intent(Intent::Saver).unwrap();
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::IntentChanged);
    assert_eq!(policy.mode().width, 1280);
    assert_eq!(policy.mode().cq, 72);
    assert_eq!(policy.mode().bitrate_cap_bps, 4_000_000);
}

#[test]
fn codec_fallback_rebuilds_without_a_reconnect() {
    let mut policy = settled(caps(60), Intent::Balanced);
    let mut capabilities = caps(60);
    capabilities.hevc = None;
    let decision = policy.set_capabilities(capabilities).unwrap();
    assert!(decision.changed);
    assert_eq!(decision.reason, Reason::CapabilitiesChanged);
    assert_eq!(policy.mode().codec, Codec::H264);
}

#[test]
fn no_supported_mode_is_an_error() {
    let capabilities = Capabilities {
        display_hz: 60,
        h264: None,
        hevc: None,
    };
    assert_eq!(
        Policy::new(capabilities, Intent::Balanced).unwrap_err(),
        PolicyError::NoSupportedMode
    );
}

// ---- Phase 3 plan 08 M1: the host's frame-rate ceiling ----------------

#[test]
fn a_120_hz_screen_on_a_60_hz_host_tops_out_at_60() {
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(Some(60)).unwrap();

    assert!(
        policy.ladder.iter().all(|mode| mode.fps <= 60),
        "a 60 Hz host must not be asked for 120 fps: {:?}",
        policy.ladder
    );
    assert!(policy.host_display_limited());
}

#[test]
fn a_120_hz_screen_on_a_120_hz_host_reaches_120() {
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(Some(120)).unwrap();

    assert!(
        policy.ladder.iter().any(|mode| mode.fps == 120),
        "a 120 Hz host and screen must offer 120 fps: {:?}",
        policy.ladder
    );
    assert!(!policy.host_display_limited());
}

#[test]
fn moving_to_a_60_hz_screen_rebuilds_the_ladder() {
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(Some(120)).unwrap();
    assert!(policy.ladder.iter().any(|mode| mode.fps == 120));

    let decision = policy.set_capabilities(caps_hz(60, 120)).unwrap();

    assert!(
        policy.ladder.iter().all(|mode| mode.fps <= 60),
        "a window moved to a 60 Hz screen must stop asking for 120 fps: {:?}",
        policy.ladder
    );
    assert_eq!(decision.reason, Reason::CapabilitiesChanged);
    // The host is no longer the limit: the screen is.
    assert!(!policy.host_display_limited());
}

#[test]
fn a_host_that_says_nothing_is_not_a_limit() {
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(None).unwrap();

    assert!(policy.ladder.iter().any(|mode| mode.fps == 120));
    assert!(!policy.host_display_limited());
    assert_eq!(policy.host_max_fps(), None);
}

#[test]
fn a_host_ceiling_of_zero_is_not_a_ceiling() {
    // A host that advertised `maxFps: 0` is saying nothing, not "no frames".
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(Some(0)).unwrap();

    assert_eq!(policy.host_max_fps(), None);
    assert!(policy.ladder.iter().any(|mode| mode.fps == 120));
}

#[test]
fn the_host_ceiling_does_not_raise_a_slow_screen() {
    let mut policy = settled(caps_hz(60, 120), Intent::Latency);
    policy.set_host_max_fps(Some(240)).unwrap();

    assert!(
        policy.ladder.iter().all(|mode| mode.fps <= 60),
        "a 240 Hz host cannot make a 60 Hz screen show 240 fps: {:?}",
        policy.ladder
    );
    assert!(!policy.host_display_limited());
}

#[test]
fn setting_the_same_ceiling_twice_holds() {
    let mut policy = settled(caps_hz(120, 120), Intent::Latency);
    policy.set_host_max_fps(Some(60)).unwrap();
    let decision = policy.set_host_max_fps(Some(60)).unwrap();

    assert!(!decision.changed);
    assert_eq!(decision.reason, Reason::Hold);
}
