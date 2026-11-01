import XCTest
@testable import OynaHostKit

/// Plan 02: the login-window helper is the same binary with a different mode.
/// These tests pin the defaults, because a wrong port or a missing device
/// directory means a Mac that cannot be reached before someone signs in.
final class HostOptionsTests: XCTestCase {
    func testLoginWindowDefaults() throws {
        let options = try HostOptions.parse(["oyna-host", "--login-window"])
        XCTAssertTrue(options.loginWindow)
        XCTAssertEqual(options.port, loginWindowPort)
        XCTAssertEqual(options.port, 5902, "the user host keeps 5901")
        XCTAssertEqual(options.deviceDir, loginWindowDeviceDirectory)
        XCTAssertFalse(options.requireConsent, "a login window has nobody to answer a prompt")
    }

    func testExplicitFlagsWinOverTheLoginWindowDefaults() throws {
        let options = try HostOptions.parse([
            "oyna-host", "--login-window",
            "--port", "5910",
            "--device-dir", "/tmp/helper-identity",
        ])
        XCTAssertEqual(options.port, 5910)
        XCTAssertEqual(options.deviceDir, "/tmp/helper-identity")
    }

    func testLoginWindowDefaultsDoNotLeakIntoTheUserHost() throws {
        let options = try HostOptions.parse(["oyna-host"])
        XCTAssertFalse(options.loginWindow)
        XCTAssertEqual(options.port, 5901)
        XCTAssertNil(options.deviceDir)
    }

    func testPrintPublicKeyIsItsOwnMode() throws {
        let options = try HostOptions.parse(["oyna-host", "--print-public-key", "--device-dir", "/tmp/x"])
        XCTAssertTrue(options.printPublicKey)
        XCTAssertFalse(options.loginWindow)
        XCTAssertFalse(options.selftest, "it must not fall through to capture")
    }

    func testUsageDocumentsBothFlags() {
        XCTAssertTrue(HostOptions.usage.contains("--login-window"))
        XCTAssertTrue(HostOptions.usage.contains("--print-public-key"))
        XCTAssertTrue(HostOptions.usage.contains("5902"))
    }
}
