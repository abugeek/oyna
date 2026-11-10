import QuartzCore
import XCTest

@testable import OynaRender

/// The frame-rate request, tested without a display.
///
/// The device that can prove a ProMotion panel honours the request is not the
/// machine that builds this, so the rule is kept pure and tested here; the
/// measurement side is exercised by `DisplayLink` on the device.
final class FrameRateRangeTests: XCTestCase {
    func testAFixedRangeAtTheStreamRate() {
        let range = FrameRateRange(fps: 120, displayMaximum: 120)
        XCTAssertEqual(range.minimum, 120)
        XCTAssertEqual(range.maximum, 120)
        XCTAssertEqual(range.preferred, 120)
        XCTAssertTrue(range.isReachable(fps: 120))
    }

    func testAHighRefreshRangeUpTo144Hz() {
        let range = FrameRateRange(fps: 144, displayMaximum: 144)
        XCTAssertEqual(range.minimum, 144)
        XCTAssertEqual(range.maximum, 144)
        XCTAssertEqual(range.preferred, 144)
        XCTAssertTrue(range.isReachable(fps: 144))
    }

    func testA144HzStreamClampedTo120HzDisplay() {
        let range = FrameRateRange(fps: 144, displayMaximum: 120)
        XCTAssertEqual(range.preferred, 120)
        XCTAssertFalse(range.isReachable(fps: 144))
    }

    func testARateTheDisplayCannotReachIsClampedNotRefused() {
        let range = FrameRateRange(fps: 120, displayMaximum: 60)
        XCTAssertEqual(range.preferred, 60)
        XCTAssertFalse(range.isReachable(fps: 120))
    }

    func testASlowStreamIsNotRaisedToThePanelRate() {
        // A 30 fps stream on a 120 Hz panel must stay at 30: asking for 120
        // would make the compositor repeat frames four times.
        let range = FrameRateRange(fps: 30, displayMaximum: 120)
        XCTAssertEqual(range.preferred, 30)
        XCTAssertTrue(range.isReachable(fps: 30))
    }

    func testANonPositiveRateFallsBackToSixty() {
        XCTAssertEqual(FrameRateRange(fps: 0, displayMaximum: 120).preferred, 60)
        XCTAssertEqual(FrameRateRange(fps: -5, displayMaximum: 120).preferred, 60)
    }

    func testAnUnknownDisplayMaximumFallsBackToSixty() {
        XCTAssertEqual(FrameRateRange(fps: 120, displayMaximum: 0).preferred, 60)
    }

    func testTheRangeIsNeverBelowOneHertz() {
        XCTAssertEqual(FrameRateRange(fps: 1, displayMaximum: 120).preferred, 1)
        XCTAssertGreaterThanOrEqual(FrameRateRange(fps: 0, displayMaximum: 0).minimum, 1)
    }

    func testTheRangeMapsOntoCAFrameRateRange() {
        let range = FrameRateRange(fps: 120, displayMaximum: 120)
        let ca = CAFrameRateRange(
            minimum: range.minimum,
            maximum: range.maximum,
            preferred: range.preferred
        )
        XCTAssertEqual(ca.minimum, 120)
        XCTAssertEqual(ca.maximum, 120)
        XCTAssertEqual(ca.preferred, 120)
    }
}
