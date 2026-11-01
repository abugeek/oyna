import XCTest
@testable import OynaHostKit

/// The rule the session relies on: tell each viewer about a pause transition
/// once, however many frames are dropped while paused.
final class PauseNoticeTests: XCTestCase {
    func testFirstObservationIsAnnounced() {
        var notice = PauseNotice()
        XCTAssertTrue(notice.shouldAnnounce(false), "the first frame must tell the viewer the state")
    }

    func testRepeatedStateIsSilent() {
        var notice = PauseNotice()
        _ = notice.shouldAnnounce(false)
        for _ in 0..<144 {
            XCTAssertFalse(notice.shouldAnnounce(false))
        }
    }

    func testEachTransitionIsAnnouncedOnce() {
        var notice = PauseNotice()
        XCTAssertTrue(notice.shouldAnnounce(false))
        XCTAssertTrue(notice.shouldAnnounce(true))
        XCTAssertFalse(notice.shouldAnnounce(true))
        XCTAssertFalse(notice.shouldAnnounce(true))
        XCTAssertTrue(notice.shouldAnnounce(false))
        XCTAssertFalse(notice.shouldAnnounce(false))
        XCTAssertEqual(notice.lastAnnounced, false)
    }

    func testPausingBeforeAnyFrameStillAnnounces() {
        var notice = PauseNotice()
        XCTAssertTrue(notice.shouldAnnounce(true))
        XCTAssertEqual(notice.lastAnnounced, true)
    }
}
