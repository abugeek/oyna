import Foundation
import XCTest
@testable import OynaHostKit

/// Plan 13 rule 8 / plan 14 C: a log may say which device connected, never its
/// name.
final class DeviceTagTests: XCTestCase {
    func testTagIsShortStableAndHashed() {
        let key = Data((0..<32).map { UInt8($0) })
        let tag = deviceTag(key)
        XCTAssertTrue(tag.hasPrefix("dev#"))
        XCTAssertEqual(tag.count, 10, "dev# plus six hex digits")
        XCTAssertEqual(tag, deviceTag(key), "same key, same tag")
    }

    func testDifferentDevicesGetDifferentTags() {
        let a = deviceTag(Data(repeating: 1, count: 32))
        let b = deviceTag(Data(repeating: 2, count: 32))
        XCTAssertNotEqual(a, b)
    }

    func testTagIsNotTheName() {
        // The old line printed `trusted.name`; a name must not be recoverable
        // from the tag, and the tag must not contain it.
        let name = "Abdullah's iPhone"
        let tag = deviceTag(Data(name.utf8))
        XCTAssertFalse(tag.contains("Abdullah"))
        XCTAssertFalse(tag.contains("iPhone"))
    }
}
