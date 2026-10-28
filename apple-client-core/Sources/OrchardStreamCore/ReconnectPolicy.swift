import Foundation

/// Connection phases for the native client's reconnect loop.
public enum ReconnectPhase: Equatable, Sendable {
    case idle
    /// A TCP attempt is in flight. The attempt number starts at one.
    case connecting(attempt: Int)
    /// The connection is ready; pings and media are allowed.
    case connected
    /// The attempt failed and the next one is scheduled at `retryAt`.
    case waiting(attempt: Int, retryAt: UInt64)
    /// Shutdown was requested; no further attempts or pings.
    case stopped
}

/// Why a connection attempt or an established connection failed.
public enum ReconnectFailureReason: Equatable, Sendable {
    case networkDown
    case hostUnreachable
    case other

    /// ENETDOWN/EHOSTUNREACH on macOS usually mean the app has no Local Network
    /// permission yet, or the Mac has no route to the host.
    public var suggestsLocalNetworkPermission: Bool {
        self == .networkDown || self == .hostUnreachable
    }
}

/// What the caller should do after a failure.
public struct ReconnectDecision: Equatable, Sendable {
    /// The attempt that just failed.
    public let attempt: Int
    /// The next attempt number, or nil when the loop is stopped.
    public let nextAttempt: Int?
    /// Backoff before the next attempt (zero when stopped).
    public let delayMicroseconds: UInt64
    /// Clock value at which the next attempt is due.
    public let retryAt: UInt64
    /// True once per outage when the failure suggests a missing Local Network
    /// permission.
    public let showLocalNetworkHint: Bool
}

/// Pure reconnect/backoff and ping-gating state.
///
/// The native client owns timers and sockets; this type only decides:
/// * the attempt number and the 1/2/4/8/10 s backoff,
/// * when the connection has been stable long enough to reset the backoff,
/// * whether pings are allowed (only while connected),
/// * whether the Local Network permission hint should be logged (once per outage).
///
/// Every method takes the caller's monotonic clock, so the tests inject time and
/// the client never reads a clock inside the policy.
public struct ReconnectPolicy: Sendable {
    public static let defaultInitialDelayMicroseconds: UInt64 = 1_000_000
    public static let defaultMaximumDelayMicroseconds: UInt64 = 10_000_000
    /// A connection that stays ready this long counts as stable and resets the
    /// backoff, following the Android client's "completed handshake" reset.
    public static let defaultStableAfterMicroseconds: UInt64 = 5_000_000

    public private(set) var phase: ReconnectPhase = .idle
    /// Number of the current/last attempt. Reset to zero by a stable connection.
    public private(set) var attempt = 0
    /// Set after the Local Network hint was logged; cleared by a stable session.
    public private(set) var localNetworkHintShown = false

    private let initialDelayMicroseconds: UInt64
    private let maximumDelayMicroseconds: UInt64
    private let stableAfterMicroseconds: UInt64
    private var connectedAt: UInt64?

    public init(
        initialDelayMicroseconds: UInt64 = ReconnectPolicy.defaultInitialDelayMicroseconds,
        maximumDelayMicroseconds: UInt64 = ReconnectPolicy.defaultMaximumDelayMicroseconds,
        stableAfterMicroseconds: UInt64 = ReconnectPolicy.defaultStableAfterMicroseconds
    ) {
        self.initialDelayMicroseconds = max(initialDelayMicroseconds, 1)
        self.maximumDelayMicroseconds = max(maximumDelayMicroseconds, initialDelayMicroseconds)
        self.stableAfterMicroseconds = stableAfterMicroseconds
    }

    /// True only between ``connectionReady(at:)`` and the next failure/shutdown.
    public var pingsAllowed: Bool {
        if case .connected = phase { return true }
        return false
    }

    /// Starts the next attempt, or returns nil when the loop is stopped.
    public mutating func beginAttempt() -> Int? {
        guard phase != .stopped else { return nil }
        attempt += 1
        connectedAt = nil
        phase = .connecting(attempt: attempt)
        return attempt
    }

    /// Marks the TCP connection ready. Pings become allowed.
    public mutating func connectionReady(at now: UInt64) {
        guard phase != .stopped else { return }
        connectedAt = now
        phase = .connected
    }

    /// Resets the backoff after the connection has been up for the stability
    /// window. Returns true when this call performed the reset.
    ///
    /// The client calls this from its one-second ping tick.
    @discardableResult
    public mutating func connectionStable(at now: UInt64) -> Bool {
        guard case .connected = phase, let connectedAt, now >= connectedAt else { return false }
        guard now &- connectedAt >= stableAfterMicroseconds else { return false }
        attempt = 0
        localNetworkHintShown = false
        return true
    }

    /// Records a failure and schedules the next attempt.
    ///
    /// One line per failed attempt is the caller's job; the decision carries the
    /// attempt number and delay so the log cannot disagree with the state.
    public mutating func connectionFailed(
        at now: UInt64,
        reason: ReconnectFailureReason
    ) -> ReconnectDecision {
        guard phase != .stopped else {
            return ReconnectDecision(
                attempt: attempt,
                nextAttempt: nil,
                delayMicroseconds: 0,
                retryAt: now,
                showLocalNetworkHint: false)
        }
        let failedAttempt = max(attempt, 1)
        let delay = min(
            Self.retryDelay(
                forFailedAttempt: failedAttempt,
                initial: initialDelayMicroseconds,
                maximum: maximumDelayMicroseconds),
            maximumDelayMicroseconds)
        let hint = reason.suggestsLocalNetworkPermission && !localNetworkHintShown
        if hint { localNetworkHintShown = true }
        connectedAt = nil
        let retryAt = Self.saturatingAdd(now, delay)
        phase = .waiting(attempt: failedAttempt, retryAt: retryAt)
        return ReconnectDecision(
            attempt: failedAttempt,
            nextAttempt: failedAttempt == Int.max ? nil : failedAttempt + 1,
            delayMicroseconds: delay,
            retryAt: retryAt,
            showLocalNetworkHint: hint)
    }

    /// Stops the loop. Timers and sockets are cancelled by the caller.
    public mutating func shutdown() {
        phase = .stopped
        connectedAt = nil
    }

    /// 1 s, 2 s, 4 s, 8 s, then 10 s for every later attempt.
    public static func retryDelay(forFailedAttempt attempt: Int) -> UInt64 {
        retryDelay(
            forFailedAttempt: attempt,
            initial: defaultInitialDelayMicroseconds,
            maximum: defaultMaximumDelayMicroseconds)
    }

    private static func retryDelay(
        forFailedAttempt attempt: Int,
        initial: UInt64,
        maximum: UInt64
    ) -> UInt64 {
        guard attempt > 1 else { return min(initial, maximum) }
        var delay = min(initial, maximum)
        for _ in 1..<attempt {
            if delay >= maximum { return maximum }
            delay = delay > maximum / 2 ? maximum : delay * 2
        }
        return delay
    }

    private static func saturatingAdd(_ first: UInt64, _ second: UInt64) -> UInt64 {
        let (sum, overflow) = first.addingReportingOverflow(second)
        return overflow ? UInt64.max : sum
    }
}
