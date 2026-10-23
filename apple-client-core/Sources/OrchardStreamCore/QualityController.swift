public struct QualityController: Sendable {
    private var current: Int
    private let ceiling: Int
    private var badSamples = 0
    private var goodSamples = 0

    public init(bitrate: Int) {
        ceiling = max(1000, bitrate)
        current = ceiling
    }

    public mutating func update(rtt: Double, decodeMilliseconds: Double, fps: Int,
                                 dropped: Int, constrained: Bool) -> Int? {
        let overloaded = constrained || rtt > 80 || decodeMilliseconds > 1000 / Double(max(1, fps)) || dropped > 0
        if overloaded { badSamples += 1; goodSamples = 0 }
        else { goodSamples += 1; badSamples = 0 }
        if badSamples >= 3 {
            badSamples = 0
            let next = max(1000, current * 3 / 4)
            if next != current { current = next; return next }
        } else if goodSamples >= 10 {
            goodSamples = 0
            let next = min(ceiling, current + max(500, current / 10))
            if next != current { current = next; return next }
        }
        return nil
    }
}
