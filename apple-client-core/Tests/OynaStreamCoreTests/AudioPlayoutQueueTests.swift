@testable import OynaStreamCore
import XCTest

final class AudioPlayoutQueueTests: XCTestCase {
    private let frame = 0.020, hold = 0.040

    /// The clock and caller as `AudioPlayback` runs them.
    private struct Player {
        var queue = AudioPlayoutQueue()
        var anchor: (pts: Double, local: Double)?
        var overfull = 0
        /// Played packets as (pts, local time heard).
        var heard: [(pts: Double, at: Double)] = []
        var end = 0.0

        mutating func receive(pts: Double, now: Double, frame: Double, hold: Double) -> AudioPlayoutQueue.Step {
            var target = anchor.map { $0.local + pts - $0.pts } ?? .infinity
            // PlaybackClock.anchorIfNeeded moves an impossible timeline itself.
            if target - now > 0.500 || target < now - 0.150 {
                anchor = (pts, now + hold)
                target = now + hold
            }
            var step = queue.step(target: target, now: now, duration: frame, startupDelay: hold)
            if case .reanchor(let full) = step {
                if full { overfull += 1 }
                anchor = (pts, now + hold)
                step = queue.step(target: now + hold, now: now, duration: frame, startupDelay: hold)
            }
            if case .play(let silence, let drift) = step {
                let start = (end >= now ? end : now + AudioPlayoutQueue.schedulingMargin) + silence
                heard.append((pts, start))
                end = start + frame
                if let drift, abs(drift) <= 0.045 { anchor!.local += drift * 0.08 }
            }
            return step
        }
    }

    func testSteadySoundIsNeverSkipped() {
        var player = Player()
        for i in 0..<500 { _ = player.receive(pts: Double(i) * frame, now: Double(i) * frame, frame: frame, hold: hold) }
        XCTAssertEqual(player.heard.count, 500)
        XCTAssertEqual(player.overfull, 0)
        for i in 1..<500 { XCTAssertEqual(player.heard[i].at - player.heard[i - 1].at, frame, accuracy: 0.001) }
    }

    /// The bug: a two-second stall delivered 100 packets at once and restarted
    /// the player for every 0.3 s of them.
    func testBurstAfterAStallMovesTheTimelineOnce() {
        var player = Player()
        for i in 0..<50 { _ = player.receive(pts: Double(i) * frame, now: Double(i) * frame, frame: frame, hold: hold) }
        for i in 50..<150 { _ = player.receive(pts: Double(i) * frame, now: 3.0, frame: frame, hold: hold) }
        XCTAssertLessThanOrEqual(player.end - 3.0, AudioPlayoutQueue.limit + 2 * frame)
        for i in 150..<250 { _ = player.receive(pts: Double(i) * frame, now: Double(i) * frame, frame: frame, hold: hold) }
        XCTAssertEqual(player.overfull, 1)
        // Back to the usual hold, without a gap where the skipped sound was.
        let last = player.heard.last!
        XCTAssertEqual(last.at - last.pts, hold, accuracy: 0.030)
        let resumed = player.heard.filter { $0.at > 3.02 }
        for (a, b) in zip(resumed, resumed.dropFirst()) { XCTAssertLessThan(b.at - a.at, 0.050) }
    }

    /// Whatever the timeline claims, skipping must end.
    func testAPacketFarAheadIsSkippedOnlyWhileTheQueueDrains() {
        var player = Player()
        for i in 0..<10 { _ = player.receive(pts: Double(i) * frame, now: 0, frame: frame, hold: hold) }
        var skipped = 0
        for i in 0..<50 {
            if case .play = player.receive(pts: 100 + Double(i) * frame, now: Double(i) * frame, frame: frame, hold: hold) { break }
            skipped += 1
        }
        XCTAssertGreaterThan(skipped, 0)
        XCTAssertLessThan(Double(skipped) * frame, AudioPlayoutQueue.limit)
    }
}
