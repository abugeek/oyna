import XCTest

@testable import OrchardStreamCore

// WS-13d TASK 1: the reconnect/backoff and ping-lifecycle rules are pure state,
// so they live in OrchardStreamCore and are tested without a socket or a clock.
final class ReconnectPolicyTests: XCTestCase {
    func testInitialStateDoesNotPingOrRetry() {
        let policy = ReconnectPolicy()
        XCTAssertEqual(policy.phase, .idle)
        XCTAssertEqual(policy.attempt, 0)
        XCTAssertFalse(policy.pingsAllowed)
        XCTAssertFalse(policy.localNetworkHintShown)
    }

    func testBackoffSequenceIsOneTwoFourEightThenTenSecondCap() throws {
        var policy = ReconnectPolicy()
        let expectedMillis: [UInt64] = [1_000, 2_000, 4_000, 8_000, 10_000, 10_000]
        for (index, millis) in expectedMillis.enumerated() {
            let attempt = try XCTUnwrap(policy.beginAttempt())
            XCTAssertEqual(attempt, index + 1)
            XCTAssertEqual(policy.phase, .connecting(attempt: index + 1))
            XCTAssertFalse(policy.pingsAllowed)
            let now: UInt64 = 1_000_000
            let decision = policy.connectionFailed(at: now, reason: .other)
            XCTAssertEqual(decision.attempt, index + 1)
            XCTAssertEqual(decision.nextAttempt, index + 2)
            XCTAssertEqual(decision.delayMicroseconds, millis * 1_000)
            XCTAssertEqual(decision.retryAt, now + millis * 1_000)
            XCTAssertFalse(decision.showLocalNetworkHint)
            XCTAssertEqual(policy.attempt, index + 1)
            XCTAssertEqual(policy.phase, .waiting(attempt: index + 1,
                                                 retryAt: now + millis * 1_000))
            XCTAssertFalse(policy.pingsAllowed)
        }
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 0), 1_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 1), 1_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 2), 2_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 3), 4_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 4), 8_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 5), 10_000_000)
        XCTAssertEqual(ReconnectPolicy.retryDelay(forFailedAttempt: 99), 10_000_000)
    }

    func testBeginAttemptAfterWaitingIncrementsTheAttemptNumber() {
        var policy = ReconnectPolicy()
        XCTAssertEqual(policy.beginAttempt(), 1)
        _ = policy.connectionFailed(at: 0, reason: .other)
        XCTAssertEqual(policy.beginAttempt(), 2)
        XCTAssertEqual(policy.phase, .connecting(attempt: 2))
        XCTAssertEqual(policy.beginAttempt(), 3)
        XCTAssertEqual(policy.phase, .connecting(attempt: 3))
    }

    func testPingsAreAllowedOnlyWhileConnected() {
        var policy = ReconnectPolicy()
        XCTAssertFalse(policy.pingsAllowed)
        _ = policy.beginAttempt()
        XCTAssertFalse(policy.pingsAllowed)
        policy.connectionReady(at: 0)
        XCTAssertEqual(policy.phase, .connected)
        XCTAssertTrue(policy.pingsAllowed)
        _ = policy.connectionFailed(at: 0, reason: .other)
        XCTAssertFalse(policy.pingsAllowed)
        policy.shutdown()
        XCTAssertFalse(policy.pingsAllowed)
    }

    func testStableConnectionResetsTheBackoffAfterTheStabilityWindow() {
        var policy = ReconnectPolicy()
        _ = policy.beginAttempt()
        _ = policy.connectionFailed(at: 0, reason: .other)
        XCTAssertEqual(policy.attempt, 1)
        _ = policy.beginAttempt()
        policy.connectionReady(at: 10_000_000)
        XCTAssertFalse(policy.connectionStable(at: 10_000_000))
        XCTAssertFalse(policy.connectionStable(at: 14_999_999))
        XCTAssertEqual(policy.attempt, 2)
        XCTAssertTrue(policy.connectionStable(at: 15_000_000))
        XCTAssertEqual(policy.attempt, 0)
        XCTAssertEqual(policy.phase, .connected)
        // The next failure starts again at one second.
        _ = policy.beginAttempt()
        let decision = policy.connectionFailed(at: 20_000_000, reason: .other)
        XCTAssertEqual(decision.attempt, 1)
        XCTAssertEqual(decision.delayMicroseconds, 1_000_000)
    }

    func testLocalNetworkHintIsShownOncePerOutageAndAgainAfterStable() {
        var policy = ReconnectPolicy()
        _ = policy.beginAttempt()
        XCTAssertTrue(policy.connectionFailed(at: 0, reason: .networkDown).showLocalNetworkHint)
        XCTAssertTrue(policy.localNetworkHintShown)
        _ = policy.beginAttempt()
        XCTAssertFalse(policy.connectionFailed(at: 0, reason: .hostUnreachable).showLocalNetworkHint)
        _ = policy.beginAttempt()
        XCTAssertFalse(policy.connectionFailed(at: 0, reason: .other).showLocalNetworkHint)

        policy.connectionReady(at: 100)
        XCTAssertTrue(policy.connectionStable(at: 5_000_100))
        XCTAssertFalse(policy.localNetworkHintShown)
        _ = policy.beginAttempt()
        XCTAssertTrue(policy.connectionFailed(at: 6_000_000, reason: .networkDown)
            .showLocalNetworkHint)
    }

    func testShutdownStopsRetriesAndPings() {
        var policy = ReconnectPolicy()
        _ = policy.beginAttempt()
        _ = policy.connectionFailed(at: 0, reason: .other)
        policy.shutdown()
        XCTAssertEqual(policy.phase, .stopped)
        XCTAssertNil(policy.beginAttempt())
        let decision = policy.connectionFailed(at: 1_000, reason: .networkDown)
        XCTAssertEqual(decision.attempt, 1)
        XCTAssertNil(decision.nextAttempt)
        XCTAssertEqual(decision.delayMicroseconds, 0)
        XCTAssertEqual(decision.retryAt, 1_000)
        XCTAssertFalse(decision.showLocalNetworkHint)
        XCTAssertFalse(policy.pingsAllowed)
        XCTAssertEqual(policy.phase, .stopped)
    }

    func testRetryDeadlineSaturatesInsteadOfOverflowing() {
        var policy = ReconnectPolicy()
        _ = policy.beginAttempt()
        let decision = policy.connectionFailed(at: UInt64.max - 10, reason: .other)
        XCTAssertEqual(decision.retryAt, UInt64.max)
    }
}
