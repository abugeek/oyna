/// Evaluate liveness against the queue snapshot, before UI callbacks can
/// suspend its consumer. A late first tick must allow a recovery request
/// to finish before discarding a link that is still carrying packets.
public struct StreamWatchdog: Sendable {
    private var recoveryStarted: Double?
    private var stalledFrameTime: Double?

    public init() {}

    public enum Action: Equatable, Sendable {
        case none, requestKeyframe, reconnect
    }

    public mutating func check(snapshot: Double, lastPacket: Double, lastVideo: Double,
                               paused: Bool) -> Action {
        if snapshot - lastPacket > 5 { return .reconnect }
        let gap = snapshot - lastVideo
        guard !paused, gap > 1 else {
            recoveryStarted = nil
            return .none
        }
        if recoveryStarted == nil || stalledFrameTime != lastVideo {
            stalledFrameTime = lastVideo
            recoveryStarted = snapshot
        }
        if gap > 10, let recoveryStarted, snapshot - recoveryStarted >= 1 {
            return .reconnect
        }
        return .requestKeyframe
    }
}
