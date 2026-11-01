import XCTest
@testable import OynaHostKit

final class VirtualDisplayTests: XCTestCase {
    func testParsesSizes() {
        XCTAssertEqual(VirtualDisplaySize.parse("2560x1440"),
                       VirtualDisplaySize(width: 2560, height: 1440))
        XCTAssertEqual(VirtualDisplaySize.parse("1920X1080"),
                       VirtualDisplaySize(width: 1920, height: 1080))
        XCTAssertEqual(VirtualDisplaySize.parse("1024x640"),
                       VirtualDisplaySize(width: 1024, height: 640))
    }

    func testRejectsMalformedSizes() {
        for text in ["", "2560", "2560x", "x1440", "2560x1440x2",
                     "0x720", "319x480", "2560x239", "99999x1440",
                     "-1920x1080", "1920.5x1080", "wide x tall"] {
            XCTAssertNil(VirtualDisplaySize.parse(text), "should reject \(text)")
        }
    }

    func testSizeDescription() {
        XCTAssertEqual(VirtualDisplaySize(width: 1280, height: 720).description, "1280x720")
    }

    /// The SPI classes are present on macOS 11+; when they are not, the host
    /// must take the fallback path rather than crash. This asserts the shape of
    /// the answer, not that this machine has a WindowServer session.
    func testAvailabilityIsReportedWithAReasonWhenMissing() {
        if VirtualDisplay.isAvailable {
            XCTAssertNil(VirtualDisplay.unavailableReason)
        } else {
            XCTAssertNotNil(VirtualDisplay.unavailableReason)
        }
    }

    func testDisplaysOnlineDoesNotCrash() {
        // No display-less CI requirement: an empty list is a valid answer.
        _ = VirtualDisplay.displaysOnline()
    }

    /// Opt-in: `OYNA_VIRTUAL_DISPLAY_TEST=1 swift test --filter VirtualDisplayLive`.
    /// Skipped by default because it changes the machine's display layout.
    func testLiveCreateResizeDestroy() throws {
        guard ProcessInfo.processInfo.environment["OYNA_VIRTUAL_DISPLAY_TEST"] == "1" else {
            throw XCTSkip("set OYNA_VIRTUAL_DISPLAY_TEST=1 to create a real virtual display")
        }
        try XCTSkipUnless(VirtualDisplay.isAvailable, "CGVirtualDisplay SPI unavailable")

        let baseline = VirtualDisplay.displaysOnline()
        let display = try VirtualDisplay.create(width: 2560, height: 1440)
        defer { display.destroy() }

        XCTAssertTrue(VirtualDisplay.displaysOnline().contains(display.displayID))
        XCTAssertEqual(display.backingSize, VirtualDisplaySize(width: 5120, height: 2880))

        try display.apply(size: VirtualDisplaySize(width: 1920, height: 1080))
        XCTAssertEqual(display.size, VirtualDisplaySize(width: 1920, height: 1080))
        XCTAssertEqual(display.backingSize, VirtualDisplaySize(width: 3840, height: 2160))

        // 4096x2304 at 2x would be 8192x4608 px, over the descriptor's
        // 7680x4320; the guard must refuse before touching WindowServer.
        XCTAssertThrowsError(try display.apply(size: VirtualDisplaySize(width: 4096, height: 2304)))

        display.destroy()
        XCTAssertFalse(VirtualDisplay.displaysOnline().contains(display.displayID))
        XCTAssertEqual(Set(VirtualDisplay.displaysOnline()), Set(baseline))
    }
}
