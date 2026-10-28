import XCTest

@testable import OrchardStreamCore

// WS-13f: decode-error recovery is pure state so it can be tested without
// VideoToolbox, a clock, or a socket.
final class DecodeRecoveryPolicyTests: XCTestCase {
    func testBurstOfFailuresSendsExactlyOneKeyframeRequest() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        let first = policy.decodeFailed(at: 1_000, status: -12_909)
        XCTAssertTrue(first.requestKeyframe)
        XCTAssertTrue(first.firstFailure)
        XCTAssertEqual(first.failuresInBurst, 1)
        for index in 0..<29 {
            let action = policy.decodeFailed(at: 1_000 + UInt64(index) * 10_000, status: -12_909)
            XCTAssertFalse(action.requestKeyframe, "failure \(index + 2)")
        }
        XCTAssertEqual(policy.phase, .waitingForKeyframe)
        XCTAssertEqual(policy.totalDecodeFailures, 30)
        XCTAssertEqual(policy.totalKeyframeRequests, 1)
    }

    func testSecondRequestOnlyAfter500MillisecondsWithoutAKeyframe() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        XCTAssertTrue(policy.decodeFailed(at: 10_000, status: -12_909).requestKeyframe)
        XCTAssertFalse(policy.decodeFailed(at: 509_999, status: -12_909).requestKeyframe)
        XCTAssertTrue(policy.decodeFailed(at: 510_000, status: -12_909).requestKeyframe)
        XCTAssertFalse(policy.decodeFailed(at: 800_000, status: -12_909).requestKeyframe)
        XCTAssertTrue(policy.decodeFailed(at: 1_010_000, status: -12_909).requestKeyframe)
        XCTAssertEqual(policy.totalKeyframeRequests, 3)
    }

    func testKeyframeResetsEverythingAndReportsRecoveryTime() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        _ = policy.decodeFailed(at: 1_000_000, status: -12_909)
        _ = policy.decodeFailed(at: 1_100_000, status: -12_909)
        let frame = policy.videoFrame(isKeyframe: true, at: 1_250_000)
        XCTAssertEqual(frame.decision, .decode)
        XCTAssertEqual(frame.recoveredAfterMicroseconds, 250_000)
        XCTAssertEqual(frame.burstFailures, 2)
        XCTAssertEqual(frame.burstRequests, 1)
        XCTAssertEqual(frame.lastStatus, -12_909)
        XCTAssertEqual(policy.phase, .streaming)
        XCTAssertEqual(policy.totalRecoveries, 1)
        XCTAssertEqual(policy.lastRecoveryMicroseconds, 250_000)
        XCTAssertEqual(policy.droppedFrames, 0)
        // A fresh burst requests immediately, not 500 ms after the last request.
        XCTAssertTrue(policy.decodeFailed(at: 1_300_000, status: -12_909).requestKeyframe)
    }

    func testNonKeyFramesAreDroppedWhileWaitingForKeyframe() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        _ = policy.decodeFailed(at: 0, status: -12_909)
        let first = policy.videoFrame(isKeyframe: false, at: 10_000)
        XCTAssertEqual(first.decision, .dropWaitingForKeyframe)
        XCTAssertNil(first.recoveredAfterMicroseconds)
        let second = policy.videoFrame(isKeyframe: false, at: 20_000)
        XCTAssertEqual(second.decision, .dropWaitingForKeyframe)
        XCTAssertEqual(policy.droppedFrames, 2)
        let keyframe = policy.videoFrame(isKeyframe: true, at: 30_000)
        XCTAssertEqual(keyframe.decision, .decode)
        XCTAssertEqual(policy.droppedFrames, 2)
        XCTAssertEqual(policy.phase, .streaming)
    }

    func testNoRequestWhileDisconnected() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(false)
        XCTAssertFalse(policy.decodeFailed(at: 0, status: -12_909).requestKeyframe)
        XCTAssertEqual(policy.totalKeyframeRequests, 0)
        XCTAssertEqual(policy.phase, .waitingForKeyframe)
        policy.setConnected(true)
        // The first failure after reconnecting is allowed to request at once.
        XCTAssertTrue(policy.decodeFailed(at: 10_000, status: -12_909).requestKeyframe)
        XCTAssertEqual(policy.totalKeyframeRequests, 1)
    }

    func testAStallWithoutDecodeErrorsDoesNotRequestAKeyframe() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        let first = policy.videoFrame(isKeyframe: false, at: 0)
        XCTAssertEqual(first.decision, .decode)
        let afterStall = policy.videoFrame(isKeyframe: false, at: 2_000_000)
        XCTAssertEqual(afterStall.decision, .decode)
        XCTAssertEqual(policy.phase, .streaming)
        XCTAssertEqual(policy.totalKeyframeRequests, 0)
        XCTAssertEqual(policy.totalDecodeFailures, 0)
    }

    func testAKeyframeArrivingAfterARateLimitedBurstClearsTheBurst() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        _ = policy.decodeFailed(at: 0, status: -12_909)
        _ = policy.decodeFailed(at: 500_000, status: -12_909)
        let frame = policy.videoFrame(isKeyframe: true, at: 600_000)
        XCTAssertEqual(frame.burstRequests, 2)
        XCTAssertEqual(frame.recoveredAfterMicroseconds, 600_000)
        XCTAssertEqual(policy.totalKeyframeRequests, 2)
        XCTAssertEqual(policy.phase, .streaming)
    }

    func testConnectionLossStopsRequestsButKeepsWaitingForAKeyframe() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        _ = policy.decodeFailed(at: 0, status: -12_909)
        policy.setConnected(false)
        XCTAssertFalse(policy.decodeFailed(at: 600_000, status: -12_909).requestKeyframe)
        XCTAssertEqual(policy.phase, .waitingForKeyframe)
        XCTAssertEqual(
            policy.videoFrame(isKeyframe: false, at: 700_000).decision,
            .dropWaitingForKeyframe)
        policy.setConnected(true)
        XCTAssertEqual(
            policy.videoFrame(isKeyframe: true, at: 800_000).recoveredAfterMicroseconds,
            800_000)
    }

    func testResetForNewSessionClearsTheBurstAndKeepsCounters() {
        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        _ = policy.decodeFailed(at: 0, status: -12_909)
        _ = policy.videoFrame(isKeyframe: false, at: 10_000)
        policy.resetForNewSession()
        XCTAssertEqual(policy.phase, .streaming)
        XCTAssertEqual(policy.totalDecodeFailures, 1)
        XCTAssertEqual(policy.totalKeyframeRequests, 1)
        XCTAssertEqual(policy.droppedFrames, 1)
        XCTAssertEqual(policy.videoFrame(isKeyframe: false, at: 20_000).decision, .decode)
    }
}

/// The client must use the shared control encoder, not hand-written bytes.
final class KeyframeRequestPacketTests: XCTestCase {
    func testRequestKeyframeControlPacketMatchesTheCorpus() throws {
        let packet = OPV1Packet.control(ControlCommand.requestKeyframe.rawValue)
        let vector = try OPV1VectorCorpus.frame(named: "control_request_keyframe")
        XCTAssertEqual(packet.type, .control)
        XCTAssertEqual(packet.payload, vector.payload)
        XCTAssertEqual(packet.payload, Data([1]))
        XCTAssertEqual(try packet.encodedFrame(), try vector.encoded())
    }
}
