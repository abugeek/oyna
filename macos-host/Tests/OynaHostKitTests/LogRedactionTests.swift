import XCTest
@testable import OynaHostKit

/// Plan 14 C: a log is private, so addresses never appear in the clear.
final class LogRedactionTests: XCTestCase {
    func testAnAddressBecomesAPseudonym() {
        let redacted = redactAddresses("client connected from 192.168.1.10:59123")
        XCTAssertFalse(redacted.contains("192.168.1.10"))
        XCTAssertTrue(redacted.contains("peer#"))
        XCTAssertTrue(redacted.hasSuffix(":59123"), "the port stays readable: it is not identifying")
    }

    func testTheSameAddressGetsTheSamePseudonymInOneProcess() {
        let first = redactAddresses("from 10.0.0.5")
        let second = redactAddresses("again from 10.0.0.5")
        let firstTag = first.components(separatedBy: " ").last
        let secondTag = second.components(separatedBy: " ").last
        XCTAssertEqual(firstTag, secondTag)
    }

    func testDifferentAddressesGetDifferentPseudonyms() {
        XCTAssertNotEqual(pseudonym(for: "10.0.0.5"), pseudonym(for: "10.0.0.6"))
    }

    func testThreePartVersionsAreNotAddresses() {
        XCTAssertEqual(redactAddresses("oyna-host 0.1.0 starting"), "oyna-host 0.1.0 starting")
        XCTAssertEqual(redactAddresses("protocol v1.2.3"), "protocol v1.2.3")
    }

    func testAFourPartNumberIsTreatedAsAnAddress() {
        // Four dotted numbers are indistinguishable from an address, so they are
        // redacted. Nothing in the host logs prints four-part versions, and
        // guessing wrong the other way would leak a real address.
        XCTAssertEqual(redactAddresses("protocol 1.0.0.1"), "protocol peer#" +
            redactAddresses("1.0.0.1").dropFirst("peer#".count))
    }

    func testLongerDottedRunsAreLeftAlone() {
        XCTAssertEqual(redactAddresses("1.2.3.4.5"), "1.2.3.4.5")
    }

    func testMessagesWithoutDotsAreUntouched() {
        XCTAssertEqual(redactAddresses("waiting for a client..."), "waiting for a client...")
    }

    func testAnAddressAtTheStartAndEndIsRedacted() {
        let redacted = redactAddresses("192.168.1.3")
        XCTAssertTrue(redacted.hasPrefix("peer#"))
        XCTAssertFalse(redacted.contains("192"))
    }
}
