@testable import OynaDrop
import XCTest

final class DeviceBatteryTests: XCTestCase {
    func testCrossingRequiresFreshDischargeAndRearmsAt25() {
        var warning = LowPowerWarning()
        XCTAssertFalse(warning.update(0x210))
        XCTAssertFalse(warning.update(0x219))
        XCTAssertTrue(warning.update(0x214))
        XCTAssertFalse(warning.update(0x215))
        XCTAssertFalse(warning.update(0x214))
        XCTAssertFalse(warning.update(0x219))
        XCTAssertFalse(warning.update(0x314))
        XCTAssertFalse(warning.update(0x214))
        XCTAssertFalse(warning.update(0x220))
        XCTAssertFalse(warning.update(255))
        XCTAssertFalse(warning.update(0x214))
    }
}
