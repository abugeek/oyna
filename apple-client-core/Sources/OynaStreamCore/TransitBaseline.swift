import Foundation

/// A robust anchor for the fastest achievable transit (plan 12 M2).
///
/// The obvious anchor is the absolute minimum over the session, but one lucky
/// packet — a capture or encode pipeline that happened to flush early — then
/// makes every normal packet look tens of milliseconds "late", and the playout
/// hold faithfully adds that as latency. This keeps the per-second minima
/// instead and uses a low percentile of them, so up to two unusually fast
/// seconds out of ten are ignored.
///
/// It updates once a second and never allocates per packet.
public struct TransitBaseline {
    private var minima: [Double]
    private var sorted: [Double]
    /// The fraction of the per-second minima ignored as unrepresentatively fast.
    private let percentile: Double
    private var bucketStart: Double?
    private var bucketMin = Double.infinity
    private var next = 0
    private var filled = 0
    private var cached: Double?

    /// A baseline over `seconds` of per-second minima.
    public init(seconds: Int = 10, percentile: Double = 0.30) {
        let count = max(1, seconds)
        minima = Array(repeating: .infinity, count: count)
        sorted = Array(repeating: .infinity, count: count)
        self.percentile = percentile
    }

    /// The current baseline, or `nil` before the first sample.
    public var value: Double? { cached }

    /// Records one packet's transit, in seconds, at local time `now`.
    public mutating func observe(transit: Double, now: Double) {
        if bucketStart == nil { bucketStart = now }
        if let start = bucketStart, now - start >= 1 {
            closeBucket()
            bucketStart = now
        }
        if transit < bucketMin { bucketMin = transit }
        if cached == nil { cached = transit }
    }

    /// Forgets every sample.
    public mutating func reset() {
        minima = Array(repeating: .infinity, count: minima.count)
        sorted = Array(repeating: .infinity, count: sorted.count)
        bucketStart = nil
        bucketMin = .infinity
        next = 0
        filled = 0
        cached = nil
    }

    private mutating func closeBucket() {
        if bucketMin.isFinite {
            minima[next] = bucketMin
            next = (next + 1) % minima.count
            if filled < minima.count { filled += 1 }
        }
        bucketMin = .infinity
        if filled == 0 { return }
        for index in 0..<filled { sorted[index] = minima[index] }
        for index in 1..<filled {
            let value = sorted[index]
            var position = index - 1
            while position >= 0 && sorted[position] > value {
                sorted[position + 1] = sorted[position]
                position -= 1
            }
            sorted[position + 1] = value
        }
        let rank = min(max(Int(Double(filled - 1) * percentile), 0), filled - 1)
        cached = sorted[rank]
    }
}
