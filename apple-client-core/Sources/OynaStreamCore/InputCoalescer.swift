import Foundation

/// Bounded input queue that collapses redundant pointer motion.
///
/// TCP retransmission can stall the input writer for several hundred
/// milliseconds. Without coalescing, every touch move queued during the stall
/// is replayed afterwards and the remote cursor appears to lag behind the
/// finger. Replacing queued moves with the newest one keeps buttons, keys,
/// clipboard, and wheel events intact while bounding pointer backlog to one.
public struct InputCoalescer: Sendable {
    private var pending: [OYN1Packet] = []
    private var dropped = 0

    public init() {}

    public var count: Int { pending.count }

    public var isEmpty: Bool { pending.isEmpty }

    /// Number of packets discarded only because the queue was above its hard
    /// limit. Coalesced pointer moves are not counted.
    public var droppedPackets: Int { dropped }

    public mutating func append(contentsOf packets: [OYN1Packet], limit: Int = 256) {
        for packet in packets {
            if packet.isCoalescablePointerMove {
                pending.removeAll { $0.isCoalescablePointerMove }
            }
            pending.append(packet)
        }
        if limit > 0, pending.count > limit {
            let overflow = pending.count - limit
            pending.removeFirst(overflow)
            dropped += overflow
        }
    }

    public mutating func takeBatch(limit: Int = 32) -> [OYN1Packet] {
        guard !pending.isEmpty else { return [] }
        let count = min(max(1, limit), pending.count)
        let batch = Array(pending.prefix(count))
        pending.removeFirst(count)
        return batch
    }

    public mutating func removeAll() {
        pending.removeAll(keepingCapacity: true)
        dropped = 0
    }
}
