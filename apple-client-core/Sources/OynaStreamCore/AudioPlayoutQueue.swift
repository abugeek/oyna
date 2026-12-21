/// Decides what happens to each audio packet: play it, skip it, or move the
/// playout timeline first.
///
/// Sound that arrives in a burst after a stall is more than the queue may hold.
/// The queue then plays out while arrivals are skipped, and playback resumes on
/// fresh sound. It never asks for the player to be stopped: that blocks the
/// caller for a hardware cycle, and doing it for every 0.3 s of a burst caused
/// the next stall.
public struct AudioPlayoutQueue: Sendable {
    public enum Step: Equatable, Sendable {
        /// Anchor the timeline to this packet, then ask again with its new target.
        case reanchor(overfull: Bool)
        case dropLate, dropEarly, dropQueueAhead
        /// Queue `silence` seconds and then the packet. `drift` is how far the
        /// queue runs behind the timeline, when small enough to slew away.
        case play(silence: Double, drift: Double?)
    }

    /// Earliest render time ahead of now that a newly started buffer can use.
    static let schedulingMargin = 0.010
    /// The most sound that may be waiting.
    static let limit = 0.300

    /// Local time at which everything queued has played; nil when nothing is.
    private var end: Double?
    private var consecutiveLateDrops = 0
    /// Skipping arrivals until the queue is short again. Held here, because the
    /// clock may move its own timeline halfway through a burst.
    private var draining = false

    public init() {}

    /// - Parameters:
    ///   - target: when the timeline wants the packet heard.
    ///   - startupDelay: how far ahead of now a reanchored packet lands.
    public mutating func step(target: Double, now: Double, duration: Double, startupDelay: Double) -> Step {
        let queued = max(0, (end ?? now) - now)
        if draining || target - now > Self.limit {
            // Once the queue is down to the usual hold, the reanchored packet
            // follows it without a gap. The queue always drains: a skipped
            // packet adds nothing to it.
            draining = queued > max(0.025, startupDelay)
            return draining ? .dropEarly : .reanchor(overfull: true)
        }
        if target < now - 0.080 {
            if queued <= 0.025 || consecutiveLateDrops >= 3 {
                consecutiveLateDrops = 0
                return .reanchor(overfull: false)
            }
            consecutiveLateDrops += 1
            return .dropLate
        }
        consecutiveLateDrops = 0
        guard let current = end, current >= now else {
            // First buffer, or the player underran. Resume at the live edge
            // plus a scheduling margin. Hardware output latency is not added:
            // the player renders at the scheduled time and the device delays it
            // afterwards, so adding it here would push audio behind video by
            // the full Bluetooth latency.
            let start = now + Self.schedulingMargin
            let silence = target > start + 0.025 ? target - start : 0
            end = max(target, start) + duration
            return .play(silence: silence, drift: nil)
        }
        // Playout queue has accumulated excess latency ahead of the presentation timeline.
        // Only drop when actual queued audio exceeds the latency cap so minor clock skew
        // does not cause periodic pops.
        if current - now > 0.080, current > target + 0.045 { return .dropQueueAhead }
        if target < current - 0.080 { return .dropLate }
        // Only insert silence if there is a substantial missing gap (> 45 ms, over two 20 ms frames).
        // Sub-frame jitter and clock skew play contiguously while the anchor gently slews.
        if target > current + 0.045 {
            end = target + duration
            return .play(silence: target - current, drift: nil)
        }
        if current - now > Self.limit { return .dropEarly }
        end = current + duration
        return .play(silence: 0, drift: current - target)
    }

    public mutating func reset() { self = AudioPlayoutQueue() }
}
