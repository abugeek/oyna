import Foundation
import os

// Per-stage latency accounting shared by the macOS host and client.
// The contract is `docs/design/latency-budget.md`: seven stable stage names,
// fixed 192-bucket log histograms, nearest-rank percentiles over one-second
// windows, and a ping/pong clock offset kept from the lowest-RTT sample.
//
// The wire form of the host window is `TimingPayload` (24/40/80 bytes).

/// One measured stage of the capture-to-present path.
///
/// The names are stable and are copied by the Rust host/viewer and the Kotlin
/// client. Never rename a case without a protocol-visible change.
public enum LatencyStage: Int, CaseIterable, Sendable {
    case capture = 0
    case encode
    case send
    case recv
    case reassemble
    case decode
    case present

    /// Lower-case name used by the design document, logs and telemetry.
    public var name: String {
        switch self {
        case .capture: "capture_us"
        case .encode: "encode_us"
        case .send: "send_us"
        case .recv: "recv_us"
        case .reassemble: "reassemble_us"
        case .decode: "decode_us"
        case .present: "present_us"
        }
    }
}

/// p50/p95/p99 for one stage over one aggregation window.
public struct LatencyPercentiles: Equatable, Sendable {
    public let p50Microseconds: UInt32
    public let p95Microseconds: UInt32
    public let p99Microseconds: UInt32
    /// Samples in the window. `0` means the stage was not measured here.
    public let samples: UInt64

    public init(
        p50Microseconds: UInt32,
        p95Microseconds: UInt32,
        p99Microseconds: UInt32,
        samples: UInt64
    ) {
        self.p50Microseconds = p50Microseconds
        self.p95Microseconds = p95Microseconds
        self.p99Microseconds = p99Microseconds
        self.samples = samples
    }

    /// A window with no sample. The UI renders it as `n/a`, never as zero.
    public static let notMeasured = LatencyPercentiles(
        p50Microseconds: 0, p95Microseconds: 0, p99Microseconds: 0, samples: 0)

    public var measured: Bool { samples > 0 }
}

/// One second of per-stage percentiles.
public struct LatencySnapshot: Equatable, Sendable {
    public static let stageCount = 7

    public let windowMilliseconds: UInt32
    public let stages: [LatencyPercentiles]

    public init(windowMilliseconds: UInt32, stages: [LatencyPercentiles]) {
        self.windowMilliseconds = windowMilliseconds
        self.stages = (0..<Self.stageCount).map {
            $0 < stages.count ? stages[$0] : .notMeasured
        }
    }

    public func percentiles(for stage: LatencyStage) -> LatencyPercentiles {
        guard stage.rawValue < stages.count else { return .notMeasured }
        return stages[stage.rawValue]
    }
}

// MARK: - Histogram

/// Number of log-spaced buckets: 1 us through ~67 s, matching Rust.
private let latencyBucketCount = 192

/// Maps microseconds to the Rust `bucket_index` bucket.
///
/// Values 1...7 get buckets 1...7, 8+ use four sub-buckets per octave. Zero is
/// treated as 1, and `u32.max` lands in the last bucket.
private func latencyBucketIndex(_ micros: UInt32) -> Int {
    let value = max(micros, 1)
    let log = 31 - value.leadingZeroBitCount
    if log < 3 {
        return Int(value)
    }
    let sub = Int((value >> (log - 3)) & 7)
    let index = 8 + (log - 3) * 8 + sub
    return min(index, latencyBucketCount - 1)
}

/// Inclusive upper bound of a bucket, in microseconds (Rust `bucket_upper_us`).
private func latencyBucketUpper(_ index: Int) -> UInt32 {
    if index < 8 {
        return UInt32(index + 1)
    }
    let shifted = index - 8
    let log = 3 + shifted / 8
    let sub = shifted % 8
    let shift = log - 3
    let base = UInt64(9 + sub)
    let upper = (base << shift) - 1
    return UInt32(clamping: upper)
}

/// Nearest-rank percentile over bucket counts (Rust `percentile_from_counts`).
private func latencyPercentile(
    counts: UnsafeBufferPointer<UInt32>,
    samples: UInt64,
    percentile: UInt8
) -> UInt32 {
    guard samples > 0, !counts.isEmpty else { return 0 }
    let clamped = UInt64(min(max(Int(percentile), 1), 100))
    let (product, overflow) = samples.multipliedReportingOverflow(by: clamped)
    let rank: UInt64
    if overflow {
        rank = UInt64.max
    } else {
        rank = max(1, product / 100 + (product.isMultiple(of: 100) ? 0 : 1))
    }
    var seen: UInt64 = 0
    for (index, count) in counts.enumerated() {
        seen += UInt64(count)
        if seen >= rank {
            return latencyBucketUpper(index)
        }
    }
    return latencyBucketUpper(counts.count - 1)
}

/// A tiny os_unfair_lock wrapper. It is not Sendable itself; the classes that
/// own one guard every access to their mutable state with it.
private final class LatencyLock {
    private var lock = os_unfair_lock_s()

    func withLock<T>(_ body: () -> T) -> T {
        os_unfair_lock_lock(&lock)
        defer { os_unfair_lock_unlock(&lock) }
        return body()
    }
}

/// Fixed-size log-bucket histogram of microsecond durations.
///
/// `record` is one lock, one index computation and one increment; it does not
/// allocate. Percentiles are only computed when a one-second window rotates.
public final class LatencyHistogram: @unchecked Sendable {
    private let lock = LatencyLock()
    private var buckets = [UInt32](repeating: 0, count: latencyBucketCount)
    private var sampleCount: UInt64 = 0

    public init() {}

    /// Records one duration. Saturates counts instead of growing.
    public func record(microseconds: UInt32) {
        let index = latencyBucketIndex(microseconds)
        lock.withLock {
            if buckets[index] < UInt32.max {
                buckets[index] += 1
            }
            if sampleCount < UInt64.max {
                sampleCount += 1
            }
        }
    }

    public var samples: UInt64 {
        lock.withLock { sampleCount }
    }

    public var isEmpty: Bool { samples == 0 }

    /// Percentiles for the current window without clearing it.
    public func percentiles() -> LatencyPercentiles {
        lock.withLock { percentilesLocked() }
    }

    /// Percentiles for the current window, then clears it.
    public func takePercentiles() -> LatencyPercentiles {
        lock.withLock {
            let result = percentilesLocked()
            for index in buckets.indices {
                buckets[index] = 0
            }
            sampleCount = 0
            return result
        }
    }

    public func reset() {
        lock.withLock {
            for index in buckets.indices {
                buckets[index] = 0
            }
            sampleCount = 0
        }
    }

    private func percentilesLocked() -> LatencyPercentiles {
        guard sampleCount > 0 else { return .notMeasured }
        let measured = sampleCount
        return buckets.withUnsafeBufferPointer { counts in
            LatencyPercentiles(
                p50Microseconds: latencyPercentile(counts: counts, samples: measured, percentile: 50),
                p95Microseconds: latencyPercentile(counts: counts, samples: measured, percentile: 95),
                p99Microseconds: latencyPercentile(counts: counts, samples: measured, percentile: 99),
                samples: measured)
        }
    }
}

/// Per-stage histograms for the current one-second window.
public final class LatencyWindow: @unchecked Sendable {
    private let histograms = LatencyStage.allCases.map { _ in LatencyHistogram() }

    public init() {}

    /// Records one stage duration for the current window.
    public func record(_ stage: LatencyStage, microseconds: UInt32) {
        histograms[stage.rawValue].record(microseconds: microseconds)
    }

    public func percentiles(for stage: LatencyStage) -> LatencyPercentiles {
        histograms[stage.rawValue].percentiles()
    }

    public func samples(for stage: LatencyStage) -> UInt64 {
        histograms[stage.rawValue].samples
    }

    /// Takes every stage's percentiles and clears the window.
    public func takeSnapshot(windowMilliseconds: UInt32 = 1_000) -> LatencySnapshot {
        LatencySnapshot(
            windowMilliseconds: windowMilliseconds,
            stages: histograms.map { $0.takePercentiles() })
    }
}

// MARK: - Sampler

/// Decides which frames get an expensive log line: one frame in `interval`.
///
/// The unsampled path is one lock, one increment and a modulus; it does not
/// allocate or read a clock. Interval zero behaves as one.
public final class LatencySampler: @unchecked Sendable {
    public static let defaultInterval: UInt32 = 60

    private let lock = LatencyLock()
    private var interval: UInt32
    private var counter: UInt32 = 0

    public init(interval: UInt32 = LatencySampler.defaultInterval) {
        self.interval = max(interval, 1)
    }

    public var currentInterval: UInt32 {
        lock.withLock { interval }
    }

    public func setInterval(_ value: UInt32) {
        lock.withLock { interval = max(value, 1) }
    }

    /// Returns `true` for one frame in the current interval.
    public func shouldSample() -> Bool {
        lock.withLock {
            let current = counter
            counter = counter &+ 1
            return current.isMultiple(of: interval)
        }
    }
}

// MARK: - Clock offset

/// NTP-style host/viewer clock offset kept from the lowest-RTT ping/pong.
///
/// `offset` converts a host timestamp into the viewer clock:
/// `host_time - offset` (`docs/design/latency-budget.md` section 3).
public struct LatencyClockOffset: Equatable, Sendable {
    /// Host-clock minus viewer-clock, in microseconds.
    public private(set) var offsetMicroseconds: Int64 = 0
    /// Lowest RTT sample seen so far, in microseconds (NTP-corrected).
    public private(set) var rttMicroseconds: UInt64 = 0
    /// Observed client round trip (t3 - t0), including host processing.
    public private(set) var observedRTTMicroseconds: UInt64 = 0
    /// False until the first usable pong arrives.
    public private(set) var hasSample = false

    private var bestRTTMicroseconds: UInt64 = 0

    public init() {}

    /// Records one ping/pong exchange.
    ///
    /// - Returns: true when this sample became the new best (and updated the
    ///   offset), false when it was negative or not better than the current best.
    @discardableResult
    public mutating func record(
        clientSendMicroseconds: UInt64,
        hostReceiveMicroseconds: UInt64,
        hostSendMicroseconds: UInt64,
        clientReceiveMicroseconds: UInt64
    ) -> Bool {
        let send = Int64(clamping: clientSendMicroseconds)
        let receive = Int64(clamping: clientReceiveMicroseconds)
        let hostReceive = Int64(clamping: hostReceiveMicroseconds)
        let hostSend = Int64(clamping: hostSendMicroseconds)
        let observed = receive - send
        let serverSpan = hostSend - hostReceive
        let rtt = observed - serverSpan
        // Discard a nonsensical/negative sample instead of corrupting the offset.
        guard rtt >= 0 else { return false }
        if hasSample, UInt64(rtt) > bestRTTMicroseconds {
            return false
        }
        let hostSpan = hostReceive - send
        let clientSpan = hostSend - receive
        offsetMicroseconds = Self.midpoint(hostSpan, clientSpan)
        rttMicroseconds = UInt64(rtt)
        observedRTTMicroseconds = UInt64(max(observed, 0))
        bestRTTMicroseconds = UInt64(rtt)
        hasSample = true
        return true
    }

    /// Converts a host timestamp into the viewer clock, or nil without a sample.
    public func hostToClient(_ hostMicroseconds: UInt64) -> Int64? {
        guard hasSample else { return nil }
        return Int64(clamping: hostMicroseconds) - offsetMicroseconds
    }

    /// Time from the host send timestamp to a viewer receipt (network transit).
    public func transitMicroseconds(sendHost: UInt64, clientReceipt: UInt64) -> UInt32? {
        guard let sendClient = hostToClient(sendHost) else { return nil }
        let receipt = Int64(clamping: clientReceipt)
        guard receipt >= sendClient else { return nil }
        return UInt32(clamping: receipt - sendClient)
    }

    /// Time from host capture to a viewer receipt.
    public func captureAgeMicroseconds(captureHost: UInt64, clientReceipt: UInt64) -> UInt32? {
        guard let captureClient = hostToClient(captureHost) else { return nil }
        let receipt = Int64(clamping: clientReceipt)
        return UInt32(clamping: max(0, receipt - captureClient))
    }

    /// Floors the average like `i128::midpoint` in Rust.
    private static func midpoint(_ first: Int64, _ second: Int64) -> Int64 {
        (first & second) + ((first ^ second) >> 1)
    }
}

/// Thread-safe owner for the ping/pong offset (two threads update/read it).
public final class LatencyClockOffsetEstimator: @unchecked Sendable {
    private let lock = LatencyLock()
    private var model = LatencyClockOffset()

    public init() {}

    @discardableResult
    public func record(
        clientSendMicroseconds: UInt64,
        hostReceiveMicroseconds: UInt64,
        hostSendMicroseconds: UInt64,
        clientReceiveMicroseconds: UInt64
    ) -> Bool {
        lock.withLock {
            model.record(
                clientSendMicroseconds: clientSendMicroseconds,
                hostReceiveMicroseconds: hostReceiveMicroseconds,
                hostSendMicroseconds: hostSendMicroseconds,
                clientReceiveMicroseconds: clientReceiveMicroseconds)
        }
    }

    public var snapshot: LatencyClockOffset {
        lock.withLock { model }
    }
}
