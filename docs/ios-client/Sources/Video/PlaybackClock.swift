import QuartzCore

/// Shared host-PTS playout anchor for audio and video.
///
/// Video is scheduled by AVSampleBufferRenderSynchronizer on the host PTS
/// timeline; audio schedules player-node buffers against the same anchor. The
/// short startup delay gives both pipelines room to fill without adding a
/// growing offset. A backwards timestamp (host encoder restart) or an
/// impossible future timestamp re-anchors the timeline.
@MainActor
final class PlaybackClock {
    let startupDelayUs: UInt64 = 50_000
    private(set) var anchorPtsUs: UInt64?
    private var anchorLocal: CFTimeInterval = 0
    private var maxPtsUs: UInt64 = 0

    /// Sets the anchor if needed and returns the current anchor PTS.
    @discardableResult
    func anchorIfNeeded(_ ptsUs: UInt64) -> UInt64 {
        let now = CACurrentMediaTime()
        if anchorPtsUs == nil || (maxPtsUs > 1_000_000 && ptsUs < maxPtsUs - 1_000_000) {
            anchor(ptsUs, now: now)
        }
        maxPtsUs = max(maxPtsUs, ptsUs)
        let current = anchorPtsUs ?? ptsUs
        let projected = anchorLocal + Self.seconds(from: ptsUs, to: current)
        if projected - now > 5 {
            anchor(ptsUs, now: now)
        }
        return anchorPtsUs ?? ptsUs
    }

    /// Local monotonic time at which a packet with `ptsUs` should be played.
    func targetLocalSeconds(_ ptsUs: UInt64) -> CFTimeInterval {
        let anchorPts = anchorIfNeeded(ptsUs)
        return anchorLocal + Self.seconds(from: ptsUs, to: anchorPts)
    }

    /// Difference between two host timestamps in seconds.
    ///
    /// Both are validated against `HostTimestamp.maximumMicroseconds` at the
    /// decode boundary. The subtraction stays in `Double` anyway: an `Int64`
    /// conversion traps on overflow, and one bad timestamp must not crash the
    /// viewer. `Double` is exact for the microsecond values involved here.
    private static func seconds(from ptsUs: UInt64, to anchorUs: UInt64) -> CFTimeInterval {
        (Double(ptsUs) - Double(anchorUs)) / 1_000_000
    }

    private func anchor(_ ptsUs: UInt64, now: CFTimeInterval) {
        anchorPtsUs = ptsUs
        anchorLocal = now + Double(startupDelayUs) / 1_000_000
        maxPtsUs = ptsUs
    }
}

