import Foundation
import XCTest

@testable import OrchardStreamCore

// WS-13b: the timing payload grew from 24 to 40/80 bytes (opv1-wire §3.10).
// These tests describe the parser/serializer before the implementation exists.
final class TimingPayloadTests: XCTestCase {
    private func bytes(_ hex: String) throws -> Data {
        guard hex.count.isMultiple(of: 2) else { throw OPV1VectorError.invalidHex(hex) }
        var output = Data(capacity: hex.count / 2)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else {
                throw OPV1VectorError.invalidHex(hex)
            }
            output.append(byte)
            index = next
        }
        return output
    }

    func testDecodesTheLegacyTwentyFourByteForm() throws {
        let payload = try bytes(
            "000003e800000000001e848000000000002dc6c0000000fa")
        let timing = try XCTUnwrap(TimingPayload(payload: payload))
        XCTAssertEqual(timing.framePTSMicroseconds, 1_000)
        XCTAssertEqual(timing.captureHostMicroseconds, 2_000_000)
        XCTAssertEqual(timing.sendHostMicroseconds, 3_000_000)
        XCTAssertEqual(timing.captureToSendMicroseconds, 250)
        XCTAssertNil(timing.stages)
        XCTAssertNil(timing.window)
        XCTAssertEqual(timing.encoded, payload)
    }

    func testDecodesTheFortyByteStageForm() throws {
        let stages = TimingStages(
            captureMicroseconds: 900, encodeMicroseconds: 3_500, sendMicroseconds: 120)
        let timing = TimingPayload(
            framePTSMicroseconds: 7,
            captureHostMicroseconds: 1_000,
            sendHostMicroseconds: 9_000,
            captureToSendMicroseconds: 8_000,
            stages: stages)
        XCTAssertEqual(timing.encoded.count, TimingPayload.stagesLength)
        let decoded = try XCTUnwrap(TimingPayload(payload: timing.encoded))
        XCTAssertEqual(decoded.stages, stages)
        XCTAssertNil(decoded.window)
    }

    func testDecodesTheEightyByteWindowForm() throws {
        let vector = try OPV1VectorCorpus.frame(named: "timing_with_stages")
        let timing = try XCTUnwrap(TimingPayload(payload: vector.payload))
        XCTAssertEqual(timing.framePTSMicroseconds, 1_000)
        XCTAssertEqual(
            timing.stages,
            TimingStages(
                captureMicroseconds: 900, encodeMicroseconds: 3_500, sendMicroseconds: 120))
        let window = try XCTUnwrap(timing.window)
        XCTAssertEqual(window.capture, TimingPercentiles(p50: 1_000, p95: 1_100, p99: 1_200))
        XCTAssertEqual(window.encode, TimingPercentiles(p50: 4_000, p95: 4_300, p99: 4_400))
        XCTAssertEqual(window.send, TimingPercentiles(p50: 200, p95: 220, p99: 240))
        XCTAssertEqual(window.samples, 58)
        // Reserved @36 is zero in the corpus, and re-encoding is byte-exact.
        XCTAssertEqual(timing.encoded, vector.payload)
    }

    func testAcceptsEveryLengthAboveTwentyFourAndIgnoresTheTail() throws {
        let legacy = try bytes("000003e800000000001e848000000000002dc6c0000000fa")
        XCTAssertNil(TimingPayload(payload: Data(legacy.prefix(23))))
        for length in [24, 25, 39] {
            var payload = Data(legacy.prefix(24))
            if length > 24 { payload.append(Data(repeating: 0xaa, count: length - 24)) }
            let timing = try XCTUnwrap(TimingPayload(payload: payload), "length \(length)")
            XCTAssertNil(timing.stages, "length \(length)")
            XCTAssertNil(timing.window, "length \(length)")
        }
        let stages = TimingPayload(
            framePTSMicroseconds: 7, captureHostMicroseconds: 1_000,
            sendHostMicroseconds: 9_000, captureToSendMicroseconds: 8_000,
            stages: TimingStages(
                captureMicroseconds: 900, encodeMicroseconds: 3_500, sendMicroseconds: 120))
        for length in [40, 41, 79] {
            var payload = Data(stages.encoded.prefix(40))
            if length > 40 { payload.append(Data(repeating: 0xbb, count: length - 40)) }
            let timing = try XCTUnwrap(TimingPayload(payload: payload), "length \(length)")
            XCTAssertEqual(timing.stages?.captureMicroseconds, 900, "length \(length)")
            XCTAssertNil(timing.window, "length \(length)")
        }
        var full = try OPV1VectorCorpus.frame(named: "timing_with_stages").payload
        full.append(Data(repeating: 0xcc, count: 5))
        let extended = try XCTUnwrap(TimingPayload(payload: full))
        XCTAssertEqual(extended.window?.samples, 58)
    }

    func testReservedWordIsIgnoredOnReadAndWrittenAsZero() throws {
        var payload = TimingPayload(
            framePTSMicroseconds: 7, captureHostMicroseconds: 1_000,
            sendHostMicroseconds: 9_000, captureToSendMicroseconds: 8_000,
            stages: TimingStages(
                captureMicroseconds: 900, encodeMicroseconds: 3_500, sendMicroseconds: 120)
        ).encoded
        XCTAssertEqual(Array(payload[36..<40]), [0, 0, 0, 0])
        payload[36] = 0xff
        payload[37] = 0xff
        let timing = try XCTUnwrap(TimingPayload(payload: payload))
        XCTAssertEqual(timing.stages?.encodeMicroseconds, 3_500)
        XCTAssertEqual(Array(timing.encoded[36..<40]), [0, 0, 0, 0])
    }

    func testEncodingChoosesTheSmallestFormThatCarriesTheData() {
        let base = TimingPayload(
            framePTSMicroseconds: 1, captureHostMicroseconds: 2,
            sendHostMicroseconds: 3, captureToSendMicroseconds: 1)
        XCTAssertEqual(base.encoded.count, TimingPayload.legacyLength)
        var staged = base
        XCTAssertEqual(staged.encoded.count, TimingPayload.legacyLength)
        staged = TimingPayload(
            framePTSMicroseconds: 1, captureHostMicroseconds: 2,
            sendHostMicroseconds: 3, captureToSendMicroseconds: 1,
            stages: TimingStages(captureMicroseconds: 1, encodeMicroseconds: 2, sendMicroseconds: 3))
        XCTAssertEqual(staged.encoded.count, TimingPayload.stagesLength)
        let windowed = TimingPayload(
            framePTSMicroseconds: 1, captureHostMicroseconds: 2,
            sendHostMicroseconds: 3, captureToSendMicroseconds: 1,
            window: TimingWindow(
                capture: TimingPercentiles(p50: 1, p95: 2, p99: 3),
                encode: TimingPercentiles(p50: 4, p95: 5, p99: 6),
                send: TimingPercentiles(p50: 7, p95: 8, p99: 9),
                samples: 42))
        XCTAssertEqual(windowed.encoded.count, TimingPayload.windowLength)
    }
}
