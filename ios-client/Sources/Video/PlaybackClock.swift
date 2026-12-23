import OynaStreamCore
import QuartzCore

/// The host-PTS playout anchor for audio.
///
/// Audio schedules player-node buffers against this anchor. Video no longer
/// uses it: since plan 09-M3 the picture is presented on arrival, latest frame
/// wins (R6), so audio is the clock and video follows it. The short startup
/// delay gives the audio pipeline room to fill without adding a growing offset.
/// A backwards timestamp (host encoder restart) or an impossible future
/// timestamp re-anchors the timeline.
@MainActor
final class PlaybackClock {
    /// The audio playout target, per mode (plan 12 M2).
    ///
    /// In game mode a gunshot and its muzzle flash have to feel simultaneous, so
    /// the target is two frame durations plus the jitter measured here, floored
    /// at 15 ms and capped at 40 ms. Desk mode keeps the 50 ms it always had.
    /// The rule is Rust, so all four viewers agree.
    private let audioTarget = AudioTargetHandle(deskMs: 40)
    /// The session mode, as the host confirmed it.
    var mode: SessionModeFfi = .desk {
        didSet { if mode != oldValue { reanchorForMode() } }
    }
    /// The fastest audio path seen, so the excess is measured against it.
    private var audioBaseline = TransitBaseline()
    private var audioFrameDurationUs: UInt32 = 20_000

    /// How far in the future the first packet is scheduled.
    ///
    /// This is the audio jitter target: the anchor is what both pipelines are
    /// scheduled against, so it is the hold the viewer keeps.
    var startupDelayUs: UInt64 { UInt64(audioTarget.targetMs(mode: mode)) * 1_000 }
    var startupDelay: CFTimeInterval { Double(startupDelayUs) / 1_000_000 }

    private(set) var anchorPtsUs: UInt64?
    private var anchorLocal: CFTimeInterval = 0
    private var maxPtsUs: UInt64 = 0

    /// Sets the anchor if needed and returns the current anchor PTS.
    @discardableResult
    func anchorIfNeeded(_ ptsUs: UInt64, now: CFTimeInterval = CACurrentMediaTime()) -> UInt64 {
        if anchorPtsUs == nil || (maxPtsUs > 1_000_000 && ptsUs < maxPtsUs - 1_000_000) {
            anchor(ptsUs, now: now)
        }
        maxPtsUs = max(maxPtsUs, ptsUs)
        let current = anchorPtsUs ?? ptsUs
        let projected = anchorLocal + Double(Int64(ptsUs) - Int64(current)) / 1_000_000
        if projected - now > 0.500 || projected < now - 0.150 {
            anchor(ptsUs, now: now)
        }
        return anchorPtsUs ?? ptsUs
    }

    /// Forces the playout anchor to `ptsUs` starting from `now + startupDelayUs`.
    func reanchor(_ ptsUs: UInt64, now: CFTimeInterval = CACurrentMediaTime()) {
        anchor(ptsUs, now: now)
    }

    func reset() {
        anchorPtsUs = nil
        anchorLocal = 0
        maxPtsUs = 0
    }

    /// Local monotonic time at which a packet with `ptsUs` should be played.
    func targetLocalSeconds(_ ptsUs: UInt64, now: CFTimeInterval = CACurrentMediaTime()) -> CFTimeInterval {
        let anchorPts = anchorIfNeeded(ptsUs, now: now)
        return anchorLocal + Double(Int64(ptsUs) - Int64(anchorPts)) / 1_000_000
    }

    /// Gently slews the playout anchor to track hardware clock drift without
    /// triggering periodic drops or silence insertions.
    func slewAnchor(deltaSeconds: Double) {
        guard anchorPtsUs != nil else { return }
        anchorLocal += deltaSeconds
    }

    /// Records one audio packet's arrival, so the game-mode target can follow
    /// the link (plan 12 M2).
    ///
    /// [frameDurationUs] is the packet's own duration, which the host varies by
    /// mode: 20 ms in desk mode, 10 ms in game mode.
    func observeAudio(ptsUs: UInt64, received: CFTimeInterval, frameDurationUs: UInt32) {
        let transit = received - Double(ptsUs) / 1_000_000
        audioBaseline.observe(transit: transit, now: received)
        let baseline = audioBaseline.value ?? transit
        let excess = max(0, transit - baseline)
        audioFrameDurationUs = min(max(frameDurationUs, 1), 100_000)
        audioTarget.setFrameDurationUs(us: audioFrameDurationUs)
        audioTarget.observe(excessUs: UInt32(min(excess * 1_000_000, Double(UInt32.max))))
    }

    /// The audio playout target for the current mode, for telemetry.
    var audioTargetMs: UInt32 { audioTarget.targetMs(mode: mode) }

    /// The measured audio arrival jitter p95, for telemetry.
    var audioJitterP95Ms: UInt32 { audioTarget.jitterP95Us() / 1_000 }

    /// Re-anchors when the mode changes, so the new target takes effect on the
    /// next packet rather than at the next session.
    private func reanchorForMode() {
        guard let pts = anchorPtsUs else { return }
        anchor(pts, now: CACurrentMediaTime())
    }

    private func anchor(_ ptsUs: UInt64, now: CFTimeInterval) {
        anchorPtsUs = ptsUs
        anchorLocal = now + startupDelay
        maxPtsUs = ptsUs
    }
}

