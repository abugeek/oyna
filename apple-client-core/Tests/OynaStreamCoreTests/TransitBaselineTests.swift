import XCTest
@testable import OynaStreamCore

/// The transit baseline the audio target is measured against (plan 12 M2).
final class TransitBaselineTests: XCTestCase {
    func testTheFirstSampleIsTheBaseline() {
        var baseline = TransitBaseline()
        baseline.observe(transit: 0.040, now: 0)
        XCTAssertEqual(baseline.value, 0.040)
    }

    func testNothingIsMeasuredBeforeTheFirstSample() {
        let baseline = TransitBaseline()
        XCTAssertNil(baseline.value)
    }

    func testOneLuckySecondDoesNotBecomeTheBaseline() {
        var baseline = TransitBaseline()
        // Ten seconds of a 40 ms path, with one second that flushed 30 ms early.
        for second in 0..<10 {
            let transit = second == 3 ? 0.010 : 0.040
            for packet in 0..<10 {
                baseline.observe(transit: transit, now: Double(second) + Double(packet) / 10)
            }
        }
        // The 30th percentile of the per-second minima ignores the lucky second.
        XCTAssertEqual(baseline.value, 0.040)
    }

    func testTwoFastSecondsOutOfTenAreIgnored() {
        var baseline = TransitBaseline()
        for second in 0..<10 {
            let transit = (second == 2 || second == 7) ? 0.010 : 0.040
            for packet in 0..<10 {
                baseline.observe(transit: transit, now: Double(second) + Double(packet) / 10)
            }
        }
        XCTAssertEqual(baseline.value, 0.040)
    }

    func testTheBaselineFollowsASlowerPath() {
        var baseline = TransitBaseline()
        for second in 0..<10 {
            for packet in 0..<10 {
                baseline.observe(transit: 0.040, now: Double(second) + Double(packet) / 10)
            }
        }
        XCTAssertEqual(baseline.value, 0.040)
        // The link gets slower for ten seconds; the baseline follows it.
        for second in 10..<20 {
            for packet in 0..<10 {
                baseline.observe(transit: 0.090, now: Double(second) + Double(packet) / 10)
            }
        }
        XCTAssertEqual(baseline.value, 0.090)
    }

    func testAResetForgetsEverything() {
        var baseline = TransitBaseline()
        baseline.observe(transit: 0.040, now: 0)
        baseline.reset()
        XCTAssertNil(baseline.value)
        baseline.observe(transit: 0.070, now: 100)
        XCTAssertEqual(baseline.value, 0.070)
    }
}
