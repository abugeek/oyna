import Foundation

/// Decode-recovery phase for the native client's VideoToolbox path.
public enum DecodeRecoveryPhase: Equatable, Sendable {
    /// Normal streaming; access units go to the decoder.
    case streaming
    /// A decode error was seen. Non-key frames are dropped until a keyframe
    /// arrives, and keyframes are requested at a bounded rate.
    case waitingForKeyframe
}

/// What to do with one received access unit.
public enum DecodeFrameDecision: Equatable, Sendable {
    case decode
    case dropWaitingForKeyframe
}

/// Result of offering one access unit to the policy.
public struct DecodeFrameResult: Equatable, Sendable {
    public let decision: DecodeFrameDecision
    /// Set when this keyframe ended a wait; the time since the first failure.
    public let recoveredAfterMicroseconds: UInt64?
    /// Failures in the burst that this keyframe recovered.
    public let burstFailures: Int
    /// Keyframe requests sent during that burst.
    public let burstRequests: Int
    /// Decoder status that started the burst, for the one-line summary.
    public let lastStatus: Int32?
}

/// Result of recording one decode error.
public struct DecodeFailureAction: Equatable, Sendable {
    public let requestKeyframe: Bool
    public let failuresInBurst: Int
    public let firstFailure: Bool
}

/// Pure decode-error recovery and keyframe-request policy.
///
/// Rules (`docs/design/opv1-wire.md` control command 1, host allows it in
/// view-only mode):
/// * Only explicit decode errors trigger keyframe requests. A long gap between
///   frames (a host/network stall) is not an error by itself.
/// * At most one request per 500 ms. A burst of failures sends one request;
///   while waiting, another request is sent only after 500 ms with no keyframe.
/// * While waiting, non-key access units are dropped: feeding a corrupt
///   reference to VideoToolbox or the display layer would either fail again or
///   show artefacts until the next IDR.
/// * A keyframe clears the wait and the burst and records the recovery time.
/// * No request is sent while disconnected; a keyframe still resets the state.
///
/// All methods take the caller's monotonic clock, so tests inject time and the
/// client never reads a clock inside the policy.
public struct DecodeRecoveryPolicy: Sendable {
    public static let minimumRequestIntervalMicroseconds: UInt64 = 500_000

    public private(set) var phase: DecodeRecoveryPhase = .streaming
    public private(set) var connected = false
    public private(set) var totalDecodeFailures = 0
    public private(set) var totalKeyframeRequests = 0
    public private(set) var totalRecoveries = 0
    public private(set) var droppedFrames = 0
    public private(set) var lastRecoveryMicroseconds: UInt64?

    private var burstFailures = 0
    private var burstRequests = 0
    private var firstFailureAt: UInt64?
    private var lastRequestAt: UInt64?
    private var lastStatus: Int32?

    public init() {}

    public var isWaitingForKeyframe: Bool {
        phase == .waitingForKeyframe
    }

    /// Called when the TCP connection becomes ready or drops.
    public mutating func setConnected(_ value: Bool) {
        connected = value
    }

    /// Offers one video access unit to the policy.
    public mutating func videoFrame(isKeyframe: Bool, at now: UInt64) -> DecodeFrameResult {
        if isKeyframe {
            if phase == .waitingForKeyframe {
                let recovered = firstFailureAt.map { now >= $0 ? now &- $0 : 0 }
                let result = DecodeFrameResult(
                    decision: .decode,
                    recoveredAfterMicroseconds: recovered,
                    burstFailures: burstFailures,
                    burstRequests: burstRequests,
                    lastStatus: lastStatus)
                totalRecoveries += 1
                lastRecoveryMicroseconds = recovered
                resetBurst()
                return result
            }
            return DecodeFrameResult(
                decision: .decode,
                recoveredAfterMicroseconds: nil,
                burstFailures: 0,
                burstRequests: 0,
                lastStatus: lastStatus)
        }
        if phase == .waitingForKeyframe {
            droppedFrames += 1
            return DecodeFrameResult(
                decision: .dropWaitingForKeyframe,
                recoveredAfterMicroseconds: nil,
                burstFailures: burstFailures,
                burstRequests: burstRequests,
                lastStatus: lastStatus)
        }
        return DecodeFrameResult(
            decision: .decode,
            recoveredAfterMicroseconds: nil,
            burstFailures: 0,
            burstRequests: 0,
            lastStatus: lastStatus)
    }

    /// Records one VideoToolbox decode error and decides whether to ask the
    /// host for a keyframe.
    public mutating func decodeFailed(
        at now: UInt64,
        status: Int32
    ) -> DecodeFailureAction {
        totalDecodeFailures += 1
        if phase != .waitingForKeyframe {
            phase = .waitingForKeyframe
            burstFailures = 0
            burstRequests = 0
            firstFailureAt = now
            lastRequestAt = nil
        }
        burstFailures += 1
        lastStatus = status

        var request = false
        if connected {
            if let lastRequestAt {
                if now >= lastRequestAt,
                    now &- lastRequestAt >= Self.minimumRequestIntervalMicroseconds
                {
                    request = true
                }
            } else {
                request = true
            }
        }
        if request {
            lastRequestAt = now
            burstRequests += 1
            totalKeyframeRequests += 1
        }
        return DecodeFailureAction(
            requestKeyframe: request,
            failuresInBurst: burstFailures,
            firstFailure: burstFailures == 1)
    }

    /// Drops burst/wait state for a new stream (reconnect or display switch).
    /// Cumulative counters are kept for the stats line.
    public mutating func resetForNewSession() {
        resetBurst()
    }

    private mutating func resetBurst() {
        phase = .streaming
        burstFailures = 0
        burstRequests = 0
        firstFailureAt = nil
        lastRequestAt = nil
        lastStatus = nil
    }
}
