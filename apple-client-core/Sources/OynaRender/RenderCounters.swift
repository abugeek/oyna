import Foundation

/// What a renderer has done, in the shape the telemetry overlay and the
/// verification records want it.
///
/// The percentiles are over a rolling window rather than the whole session: a
/// p95 that includes the first second of a session, when the decoder is still
/// warming up, hides a regression that only shows up once things are steady.
public struct RenderCounters: Sendable, Equatable {
    public var frames: UInt64 = 0
    public var keyframes: UInt64 = 0
    /// Frames that never reached the screen: a decode error, or no drawable.
    public var dropped: UInt64 = 0
    /// The most recent frame, in milliseconds.
    public var decodeMilliseconds: Double = 0
    public var presentMilliseconds: Double = 0
    /// Submit to on-screen, as the compositor reports it. Zero until the first
    /// presented handler fires, and always zero for offscreen rendering.
    public var displayMilliseconds: Double = 0
    /// The 95th percentile over the last `RenderWindow.capacity` frames.
    public var decodeP95Milliseconds: Double = 0
    public var presentP95Milliseconds: Double = 0

    public init() {}
}

/// The rolling window behind the percentiles.
struct RenderWindow: Sendable {
    static let capacity = 120

    private var decode: [Double] = []
    private var present: [Double] = []

    mutating func record(decodeMilliseconds: Double, presentMilliseconds: Double) {
        decode.append(decodeMilliseconds)
        present.append(presentMilliseconds)
        if decode.count > Self.capacity {
            decode.removeFirst(decode.count - Self.capacity)
        }
        if present.count > Self.capacity {
            present.removeFirst(present.count - Self.capacity)
        }
    }

    var decodeP95: Double { Self.percentile(decode, 0.95) }
    var presentP95: Double { Self.percentile(present, 0.95) }

    /// Nearest-rank: the smallest observed sample at or above `fraction`, never
    /// an interpolation. A latency p95 should be a number that actually
    /// happened, and a window of one reports that one sample.
    static func percentile(_ samples: [Double], _ fraction: Double) -> Double {
        guard !samples.isEmpty else { return 0 }
        let sorted = samples.sorted()
        let rank = Int((fraction * Double(sorted.count)).rounded(.up)) - 1
        return sorted[min(max(rank, 0), sorted.count - 1)]
    }
}
