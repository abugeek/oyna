import Foundation
import XCTest

@testable import OrchardStreamCore

// The expected buckets and percentiles in this file were produced by compiling
// the real Rust module (`crates/orchard-transport/src/latency.rs`) and printing
// its `bucket_upper_us`/`percentile_us` results. They are not re-derived from
// the Swift implementation: that would make the test tautological.
final class LatencyMetricsTests: XCTestCase {
    func testBucketUpperBoundsMatchRust() {
        let expected: [(UInt32, UInt32)] = [
            (0, 2), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 7), (7, 8),
            (8, 8), (9, 9), (10, 10), (11, 11), (15, 15), (16, 17), (17, 17),
            (31, 31), (32, 35), (33, 35), (100, 103), (255, 255), (256, 287),
            (257, 287), (900, 959), (999, 1023), (1_000, 1023), (1_001, 1023),
            (1_100, 1_151), (1_152, 1_279), (1_280, 1_407), (5_000, 5_119),
            (10_000, 10_239), (100_000, 106_495), (1_000_000, 1_048_575),
            (16_777_216, 18_874_367), (67_108_863, 67_108_863),
            (67_108_864, 67_108_863), (UInt32.max, 67_108_863),
        ]
        for (value, upper) in expected {
            let histogram = LatencyHistogram()
            histogram.record(microseconds: value)
            let result = histogram.takePercentiles()
            XCTAssertEqual(result.samples, 1, "\(value)")
            XCTAssertEqual(result.p50Microseconds, upper, "value \(value)")
            XCTAssertEqual(result.p95Microseconds, upper, "value \(value)")
            XCTAssertEqual(result.p99Microseconds, upper, "value \(value)")
        }
    }

    private struct PercentileScenario {
        let name: String
        let values: [UInt32]
        let p50: UInt32
        let p95: UInt32
        let p99: UInt32
    }

    func testPercentileScenariosMatchRust() {
        let scenarios = [
            PercentileScenario(
                name: "thousand_to_eleven_hundred", values: Array(1_000...1_100),
                p50: 1_151, p95: 1_151, p99: 1_151),
            PercentileScenario(
                name: "one_to_hundred", values: Array(1...100), p50: 51, p95: 95, p99: 103),
            PercentileScenario(
                name: "mixed",
                values: [0, 1, 2, 3, 4, 5, 1_000, 2_000, 5_000, 10_000, 100_000, 1_000_000, UInt32.max],
                p50: 1_023, p95: 67_108_863, p99: 67_108_863),
            PercentileScenario(
                name: "uniform_900_1100", values: Array(900...1_100),
                p50: 1_023, p95: 1_151, p99: 1_151),
            PercentileScenario(
                name: "single_5000", values: [5_000], p50: 5_119, p95: 5_119, p99: 5_119),
            PercentileScenario(
                name: "two_values", values: [900, 5_000], p50: 959, p95: 5_119, p99: 5_119),
            PercentileScenario(
                name: "rank_3", values: [1_000, 2_000, 3_000],
                p50: 2_047, p95: 3_071, p99: 3_071),
        ]
        for scenario in scenarios {
            let histogram = LatencyHistogram()
            for value in scenario.values { histogram.record(microseconds: value) }
            let result = histogram.takePercentiles()
            XCTAssertEqual(result.samples, UInt64(scenario.values.count), scenario.name)
            XCTAssertEqual(result.p50Microseconds, scenario.p50, "\(scenario.name) p50")
            XCTAssertEqual(result.p95Microseconds, scenario.p95, "\(scenario.name) p95")
            XCTAssertEqual(result.p99Microseconds, scenario.p99, "\(scenario.name) p99")
        }
        let rank = LatencyHistogram()
        for value in [1_000 as UInt32, 2_000, 3_000] { rank.record(microseconds: value) }
        XCTAssertEqual(rank.percentiles().p99Microseconds, 3_071)
    }

    func testEmptyHistogramReportsNotMeasured() {
        let histogram = LatencyHistogram()
        XCTAssertTrue(histogram.isEmpty)
        let result = histogram.takePercentiles()
        XCTAssertEqual(result, .notMeasured)
        XCTAssertEqual(result.samples, 0)
        XCTAssertFalse(result.measured)
    }

    func testWindowKeepsStagesSeparateAndClearsOnSnapshot() {
        let window = LatencyWindow()
        window.record(.capture, microseconds: 900)
        window.record(.capture, microseconds: 950)
        window.record(.encode, microseconds: 4_000)
        window.record(.recv, microseconds: 100)
        let snapshot = window.takeSnapshot()
        XCTAssertEqual(snapshot.windowMilliseconds, 1_000)
        XCTAssertEqual(snapshot.percentiles(for: .capture).samples, 2)
        XCTAssertEqual(snapshot.percentiles(for: .encode).samples, 1)
        XCTAssertEqual(snapshot.percentiles(for: .send).samples, 0)
        XCTAssertEqual(snapshot.percentiles(for: .recv).samples, 1)
        XCTAssertGreaterThanOrEqual(snapshot.percentiles(for: .encode).p50Microseconds, 4_000)
        let empty = window.takeSnapshot()
        XCTAssertEqual(empty.percentiles(for: .capture), .notMeasured)
    }

    func testStageNamesAreStableAndInWireOrder() {
        XCTAssertEqual(
            LatencyStage.allCases.map(\.name),
            [
                "capture_us", "encode_us", "send_us", "recv_us", "reassemble_us",
                "decode_us", "present_us",
            ])
        for (index, stage) in LatencyStage.allCases.enumerated() {
            XCTAssertEqual(stage.rawValue, index)
        }
    }

    func testSamplerMatchesTheRustSequence() {
        let sampler = LatencySampler(interval: 3)
        XCTAssertEqual(
            (0..<6).map { _ in sampler.shouldSample() },
            [
                true, false, false, true, false, false,
            ])
        let always = LatencySampler(interval: 1)
        XCTAssertTrue(always.shouldSample())
        XCTAssertTrue(always.shouldSample())
        let changing = LatencySampler(interval: 0)
        XCTAssertEqual(changing.currentInterval, 1)
        XCTAssertTrue(changing.shouldSample())
        changing.setInterval(2)
        XCTAssertEqual(changing.currentInterval, 2)
        XCTAssertFalse(changing.shouldSample())
        XCTAssertTrue(changing.shouldSample())
    }

    func testClockOffsetKeepsTheLowestRTTAndAppliesTheNTPFormula() {
        var offset = LatencyClockOffset()
        XCTAssertNil(offset.hostToClient(1_000))
        XCTAssertFalse(offset.hasSample)

        // Symmetric: t0=0, t1=1000, t2=1000, t3=4000 (the Rust test values).
        XCTAssertTrue(
            offset.record(
                clientSendMicroseconds: 0, hostReceiveMicroseconds: 1_000,
                hostSendMicroseconds: 1_000, clientReceiveMicroseconds: 4_000))
        XCTAssertEqual(offset.offsetMicroseconds, -1_000)
        XCTAssertEqual(offset.rttMicroseconds, 4_000)
        XCTAssertEqual(offset.observedRTTMicroseconds, 4_000)
        XCTAssertEqual(offset.hostToClient(5_000), 6_000)

        // A worse sample leaves the offset untouched.
        XCTAssertFalse(
            offset.record(
                clientSendMicroseconds: 0, hostReceiveMicroseconds: 2_000,
                hostSendMicroseconds: 2_000, clientReceiveMicroseconds: 9_000))
        XCTAssertEqual(offset.offsetMicroseconds, -1_000)

        // A better sample replaces it (offset 0, rtt 1000).
        XCTAssertTrue(
            offset.record(
                clientSendMicroseconds: 10_000, hostReceiveMicroseconds: 10_500,
                hostSendMicroseconds: 10_500, clientReceiveMicroseconds: 11_000))
        XCTAssertEqual(offset.offsetMicroseconds, 0)
        XCTAssertEqual(offset.rttMicroseconds, 1_000)
        XCTAssertEqual(offset.hostToClient(5_000), 5_000)
    }

    func testClockOffsetDiscardsNegativeRTTAndFloorsTheMidpoint() {
        var negative = LatencyClockOffset()
        XCTAssertFalse(
            negative.record(
                clientSendMicroseconds: 1_000, hostReceiveMicroseconds: 0,
                hostSendMicroseconds: 5_000, clientReceiveMicroseconds: 1_000))
        XCTAssertFalse(negative.hasSample)

        // hostSpan = 1, clientSpan = -2: the floor midpoint is -1, not 0.
        var odd = LatencyClockOffset()
        XCTAssertTrue(
            odd.record(
                clientSendMicroseconds: 0, hostReceiveMicroseconds: 1,
                hostSendMicroseconds: 2, clientReceiveMicroseconds: 4))
        XCTAssertEqual(odd.offsetMicroseconds, -1)
        XCTAssertEqual(odd.rttMicroseconds, 3)
    }

    func testTransitAndCaptureAgeUseTheOffset() {
        var offset = LatencyClockOffset()
        _ = offset.record(
            clientSendMicroseconds: 0, hostReceiveMicroseconds: 1_000,
            hostSendMicroseconds: 1_000, clientReceiveMicroseconds: 4_000)
        XCTAssertEqual(offset.transitMicroseconds(sendHost: 5_000, clientReceipt: 6_500), 500)
        XCTAssertEqual(offset.captureAgeMicroseconds(captureHost: 1_000, clientReceipt: 6_500), 4_500)
        XCTAssertNil(offset.transitMicroseconds(sendHost: 9_000, clientReceipt: 1_000))
    }

    func testTimingWindowPacksAHostSnapshot() {
        let window = LatencyWindow()
        for value in [900 as UInt32, 950, 1_000] {
            window.record(.capture, microseconds: value)
        }
        window.record(.encode, microseconds: 3_500)
        window.record(.send, microseconds: 120)
        let timingWindow = TimingWindow(snapshot: window.takeSnapshot())
        XCTAssertEqual(timingWindow.samples, 3)
        XCTAssertEqual(timingWindow.capture.p50Microseconds, 959)
        XCTAssertEqual(timingWindow.encode.p50Microseconds, 3_583)
        XCTAssertEqual(timingWindow.send.p50Microseconds, 127)
    }
}

final class OPV1ArrivalTimingTests: XCTestCase {
    private func ping(_ value: UInt64) -> Data {
        OPV1Packet(type: .ping, payload: PingPayload(clientSendMicroseconds: value).encoded).encoded
    }

    func testPayloadReadStartsWhenTheHeaderIsComplete() throws {
        let frame = ping(7)
        var framer = OPV1Framer()
        let header = Data(frame.prefix(16))
        let payload = Data(frame.dropFirst(16))
        XCTAssertTrue(try framer.append(header, receivedAtMicroseconds: 10_000).isEmpty)
        let arrivals = try framer.append(payload, receivedAtMicroseconds: 10_500)
        XCTAssertEqual(arrivals.count, 1)
        XCTAssertEqual(arrivals.first?.receiveMicroseconds, 500)
        XCTAssertEqual(arrivals.first?.packet.type, .ping)
    }

    func testHeaderSplitAcrossChunksUsesTheCompletingChunk() throws {
        let frame = ping(9)
        var framer = OPV1Framer()
        _ = try framer.append(Data(frame.prefix(10)), receivedAtMicroseconds: 1_000)
        _ = try framer.append(Data(frame[10..<16]), receivedAtMicroseconds: 1_300)
        let arrivals = try framer.append(Data(frame.dropFirst(16)), receivedAtMicroseconds: 2_000)
        XCTAssertEqual(arrivals.first?.receiveMicroseconds, 700)
    }

    func testAWholeFrameInOneChunkHasNoMeasuredReadInterval() throws {
        var framer = OPV1Framer()
        let arrivals = try framer.append(ping(1), receivedAtMicroseconds: 5_000)
        XCTAssertEqual(arrivals.first?.receiveMicroseconds, 0)
    }

    func testTwoFramesInOneChunkBothReportZero() throws {
        let both = ping(1) + ping(2)
        var framer = OPV1Framer()
        let arrivals = try framer.append(both, receivedAtMicroseconds: 5_000)
        XCTAssertEqual(arrivals.map(\.packet.type), [.ping, .ping])
        XCTAssertEqual(arrivals.map(\.receiveMicroseconds), [0, 0])
    }

    func testUntimedAppendReportsNoInterval() throws {
        var framer = OPV1Framer()
        XCTAssertEqual(try framer.append(ping(1)).count, 1)
    }
}
