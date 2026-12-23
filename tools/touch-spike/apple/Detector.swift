/// Decides when two devices touched. Same rules as android/.../Detector.java:
/// change both, then run ../check.sh.
///
/// This is only a hint about who is close. RSSI can be faked, so a real
/// feature must still go through pairing and the Drop policy.
struct Detector {
    static let window: Int64 = 800   // ms between the two bumps, including radio delay
    static let cooldown: Int64 = 2000

    struct Peer {
        var hasMotion: Bool
        var counter: Int
        var bumpAt: Int64?
        var samples: [(at: Int64, rssi: Int)] = []
    }

    static let rssiMin = -50              // tune per device pair from the logs
    let hasMotion: Bool
    private(set) var peers: [UInt32: Peer] = [:]
    private(set) var bumpAt: Int64?
    private var matchedAt: Int64?

    init(hasMotion: Bool) { self.hasMotion = hasMotion }

    mutating func ownBump(_ now: Int64) -> UInt32? {
        bumpAt = now
        return check(now)
    }

    mutating func peerSeen(_ id: UInt32, hasMotion: Bool, counter: Int, rssi: Int, _ now: Int64) -> UInt32? {
        guard rssi < 0 else { return nil }   // 127 means "not available"
        var peer = peers[id] ?? Peer(hasMotion: hasMotion, counter: counter)
        // Only a counter that moved forward is a bump; scanners can replay old ones.
        if (1...127).contains((counter - peer.counter) & 0xff) {
            peer.counter = counter
            peer.bumpAt = now
        }
        peer.samples.append((now, rssi))
        peer.samples.removeAll { now - $0.at > Self.window }
        peers[id] = peer
        return check(now)
    }

    func rssi(_ id: UInt32, _ now: Int64) -> Int? {
        let recent = (peers[id]?.samples ?? []).filter { now - $0.at <= Self.window }.map(\.rssi).sorted()
        return recent.count < 2 ? nil : recent[recent.count / 2]
    }

    private mutating func check(_ now: Int64) -> UInt32? {
        if let matchedAt, now - matchedAt < Self.cooldown { return nil }
        func recent(_ at: Int64?) -> Bool { at.map { now - $0 <= Self.window } ?? false }
        // Every side that can feel a bump must have felt one; two computers never match.
        guard !hasMotion || recent(bumpAt) else { return nil }
        let best = peers
            .filter { ($0.value.hasMotion || hasMotion) && (!$0.value.hasMotion || recent($0.value.bumpAt)) }
            .compactMap { entry in rssi(entry.key, now).map { (id: entry.key, rssi: $0) } }
            .filter { $0.rssi >= Self.rssiMin }
            .max { $0.rssi < $1.rssi }
        if best != nil { matchedAt = now }
        return best?.id
    }
}
