/// Tracks the keysym chosen on key-down so a modifier change cannot turn its
/// eventual key-up into a different key. SwiftUI omits modifier-only key-ups;
/// release modifiers after the last ordinary key, then reapply on the next key.
public struct KeyboardState: Sendable {
    private var keys: [String: UInt32] = [:]
    private var modifiers: Set<UInt32> = []

    public init() {}

    public mutating func event(
        identity: String, keysym: UInt32, down: Bool,
        modifiers requested: Set<UInt32>
    ) -> [OPV1Packet] {
        var packets = modifiers.subtracting(requested).sorted().map { OPV1Packet.key(down: false, keysym: $0) }
        packets += requested.subtracting(modifiers).sorted().map { .key(down: true, keysym: $0) }
        modifiers = requested
        if down {
            let chosen = keys[identity] ?? keysym
            keys[identity] = chosen
            packets.append(.key(down: true, keysym: chosen))
        } else if let chosen = keys.removeValue(forKey: identity) {
            packets.append(.key(down: false, keysym: chosen))
        }
        if keys.isEmpty {
            packets += modifiers.sorted().map { .key(down: false, keysym: $0) }
            modifiers.removeAll()
        }
        return packets
    }

    public mutating func releaseAll() -> [OPV1Packet] {
        let packets =
            keys.values.sorted().map { OPV1Packet.key(down: false, keysym: $0) }
            + modifiers.sorted().map { .key(down: false, keysym: $0) }
        keys.removeAll()
        modifiers.removeAll()
        return packets
    }
}
