/// Turns one second of a viewer's counters into the shared grader's sample.
///
/// A host sends frames only when its screen changes, so few frames says nothing
/// about the link. What does: frames that arrived or were lost and never got
/// shown, a slow round trip, and a ping that is still unanswered.
extension LinkSampleFfi {
    /// - Parameters:
    ///   - rttMs: the last round trip; 0 or less before the first one.
    ///   - shownFps: frames shown in the last second.
    ///   - missedFps: frames lost, or skipped while waiting for a repair.
    ///   - unansweredPingMs: age of a ping that has no answer yet, else 0.
    public init(rttMs: Double, shownFps: Double, missedFps: Double, unansweredPingMs: Double) {
        self.init(rttMs: rttMs > 0 ? rttMs : -1,
                  targetFps: shownFps + missedFps,
                  presentedFps: shownFps,
                  longestGapMs: unansweredPingMs)
    }
}
