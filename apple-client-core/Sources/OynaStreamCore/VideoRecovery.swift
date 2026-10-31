import Foundation

/// Sizing for the client's bounded UDP receive queues.
public enum ReceiveQueue {
    /// Largest OYN2 datagram the client accepts.
    public static let maxDatagramBytes = 1200
    /// About 1 MB of full datagrams (873). A 300 KB encoder burst is ~250
    /// datagrams, so this leaves room for several back-to-back bursts.
    public static let datagramCapacity = (1 << 20) / maxDatagramBytes
}

/// Holds access units back from the decoder until an IDR arrives.
///
/// After a lost frame the decoder session and its parameter sets are still
/// valid. Only the reference chain is broken, so skipping to the next IDR is
/// enough and avoids rebuilding the decoder.
public struct KeyframeGate: Sendable, Equatable {
    /// True while non-keyframes are being skipped.
    public private(set) var waiting = true
    /// Access units skipped while waiting, over the gate's lifetime.
    public private(set) var skipped = 0

    public init() {}

    /// Skip everything until the next keyframe decodes.
    public mutating func awaitKeyframe() { waiting = true }

    /// Whether this access unit should be decoded. Counts the ones it rejects.
    public mutating func admit(isKeyframe: Bool) -> Bool {
        guard waiting, !isKeyframe else { return true }
        skipped += 1
        return false
    }

    /// Call after an access unit decodes. A keyframe that fails to decode
    /// leaves the gate waiting.
    public mutating func decoded() { waiting = false }
}
