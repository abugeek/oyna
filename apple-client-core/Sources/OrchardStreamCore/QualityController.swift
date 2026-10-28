public struct QualityController: Sendable {
    private var current: Int
    private let ceiling: Int
    private var badSamples = 0
    private var goodSamples = 0

    public init(bitrate: Int) {
        ceiling = max(1000, bitrate)
        current = ceiling
    }

    /// Local fallback for decoder and thermal pressure only.
    ///
    /// Network loss, NACK pressure, and RTT are handled by the host's ABR
    /// from receiver reports. Reacting to them here as well made both
    /// controllers lower the bitrate for the same loss event. Decode time and
    /// low-power/thermal state are not visible to the host, so they remain a
    /// client-side concern.
    public mutating func update(
        decodeMilliseconds: Double, fps: Int,
        constrained: Bool
    ) -> Int? {
        let overloaded = constrained || decodeMilliseconds > 1000 / Double(max(1, fps))
        if overloaded {
            badSamples += 1
            goodSamples = 0
        } else {
            goodSamples += 1
            badSamples = 0
        }
        if badSamples >= 3 {
            badSamples = 0
            let next = max(1000, current * 3 / 4)
            if next != current {
                current = next
                return next
            }
        } else if goodSamples >= 10 {
            goodSamples = 0
            let next = min(ceiling, current + max(500, current / 10))
            if next != current {
                current = next
                return next
            }
        }
        return nil
    }
}
