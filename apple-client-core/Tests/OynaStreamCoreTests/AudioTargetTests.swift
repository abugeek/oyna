import XCTest
@testable import OynaStreamCore

/// The audio playout target per mode (plan 12 M2).
///
/// The same recorded trace and the same numbers are asserted in
/// `crates/viewer/src/audio_target.rs` and in the Android
/// `AudioTargetRuleTest`, so the three cannot drift apart silently.
final class AudioTargetTests: XCTestCase {
    /// A recorded arrival trace: 10 ms Opus frames over a 2.4 GHz link with a
    /// burst of retries in the middle. Each value is the packet's transit above
    /// the session baseline, in microseconds.
    private let recordedTraceUs: [UInt32] = [
        400, 900, 300, 1_100, 600, 200, 800, 500, 1_000, 700, 300, 900, 400, 1_200, 600, 200, 700,
        500, 900, 300, 1_000, 800, 400, 600, 1_100, 500, 300, 900, 700, 200, 800, 600, 1_000, 400,
        900, 500, 300, 700, 1_100, 600, 8_000, 9_500, 11_000, 12_500, 14_000, 13_000, 10_500,
        9_000, 8_500, 11_500, 12_000, 13_500, 10_000, 9_500, 8_000, 700, 500, 900, 400, 1_000,
    ]

    private func fed(frameDurationUs: UInt32, trace: [UInt32]) -> AudioTargetHandle {
        let target = AudioTargetHandle(deskMs: 50)
        target.setFrameDurationUs(us: frameDurationUs)
        for excess in trace {
            target.observe(excessUs: excess)
        }
        return target
    }

    func testDeskModeKeepsItsOwnTarget() {
        let target = fed(frameDurationUs: 10_000, trace: recordedTraceUs)
        XCTAssertEqual(target.targetMs(mode: .desk), 50)
    }

    func testACalmLinkGetsTwoFramesPlusItsJitter() {
        // 10 ms frames and 1 ms of jitter: 20 + 1.
        let target = fed(frameDurationUs: 10_000, trace: [500, 900, 300, 1_100, 600, 200, 800, 500, 1_000, 700])
        XCTAssertEqual(target.targetMs(mode: .game), 21)
    }

    func testALinkWithNoJitterAtAllStillGetsTheFloor() {
        // 5 ms frames and no jitter would be 10 ms, below the floor.
        let target = fed(frameDurationUs: 5_000, trace: Array(repeating: 0, count: 20))
        XCTAssertEqual(target.targetMs(mode: .game), 15)
    }

    func testTheRecordedBurstRaisesTheTargetByItsP95() {
        let target = fed(frameDurationUs: 10_000, trace: recordedTraceUs)
        // 2 x 10 ms frames + a p95 of 12 ms.
        XCTAssertEqual(target.jitterP95Us(), 12_000)
        XCTAssertEqual(target.targetMs(mode: .game), 32)
    }

    func testABadLinkIsCappedAtTheCeiling() {
        // 20 ms frames and 40 ms of jitter would be 80 ms; the cap is 40.
        let target = fed(frameDurationUs: 20_000, trace: Array(repeating: 40_000, count: 20))
        XCTAssertEqual(target.targetMs(mode: .game), 40)
    }

    func testTenMillisecondFramesHoldLessThanTwenty() {
        let ten = fed(frameDurationUs: 10_000, trace: recordedTraceUs)
        let twenty = fed(frameDurationUs: 20_000, trace: recordedTraceUs)
        XCTAssertLessThan(ten.targetMs(mode: .game), twenty.targetMs(mode: .game))
    }

    func testTheFrameDurationIsLearnedFromTheWire() {
        let target = AudioTargetHandle(deskMs: 50)
        XCTAssertEqual(target.frameDurationUs(), 20_000)
        target.setFrameDurationUs(us: 10_000)
        XCTAssertEqual(target.frameDurationUs(), 10_000)
        // A zero would divide the target to nothing; it is refused.
        target.setFrameDurationUs(us: 0)
        XCTAssertEqual(target.frameDurationUs(), 10_000)
    }

    func testAResetReturnsToTheFloorAndKeepsTheSettings() {
        let target = fed(frameDurationUs: 10_000, trace: recordedTraceUs)
        XCTAssertEqual(target.targetMs(mode: .game), 32)
        target.reset()
        XCTAssertEqual(target.jitterP95Us(), 0)
        XCTAssertEqual(target.targetMs(mode: .game), 20)
        // The desk target and the frame duration survive a reset: they are
        // settings, not measurements.
        XCTAssertEqual(target.targetMs(mode: .desk), 50)
        XCTAssertEqual(target.frameDurationUs(), 10_000)
    }
}
