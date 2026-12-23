// Self-check for apple/Detector.swift; same cases as Detector.java's main().
func run(_ mine: Bool, _ theirs: Bool, _ rssi: Int, _ ownAt: Int64, _ peerAt: Int64) -> Bool {
    var d = Detector(hasMotion: mine)
    var hit = false
    for t in stride(from: Int64(-500), through: 2500, by: 100) {
        if t == ownAt, d.ownBump(t) != nil { hit = true }
        let counter = peerAt >= 0 && t >= peerAt ? 0 : 255 // wraps
        if d.peerSeen(7, hasMotion: theirs, counter: counter, rssi: rssi, t) != nil { hit = true }
    }
    return hit
}
func expect(_ what: String, _ want: Bool, _ got: Bool) {
    precondition(want == got, "\(what): expected \(want)")
}
expect("both bump, close", true, run(true, true, -35, 0, 300))
expect("both bump, far", false, run(true, true, -60, 0, 300))
expect("only I bump", false, run(true, true, -35, 0, -1))
expect("only peer bumps", false, run(true, true, -35, -1, 300))
expect("bumps too far apart", false, run(true, true, -35, 0, 1500))
expect("phone to laptop", true, run(true, false, -35, 0, -1))
expect("laptop sees phone", true, run(false, true, -35, -1, 300))
expect("two laptops", false, run(false, false, -35, -1, -1))
var d = Detector(hasMotion: true)
_ = d.peerSeen(1, hasMotion: true, counter: 5, rssi: -35, 0)
_ = d.peerSeen(1, hasMotion: true, counter: 4, rssi: -35, 10)
expect("replayed old counter", false, d.ownBump(20) != nil)
_ = d.peerSeen(1, hasMotion: true, counter: 5, rssi: 127, 30)
expect("missing RSSI ignored", true, d.rssi(1, 30) == -35)
print("Detector.swift ok")
