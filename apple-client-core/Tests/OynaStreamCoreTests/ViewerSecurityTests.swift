import XCTest
@testable import OynaStreamCore

/// SEC1: the viewer has no plaintext transport. These run on the JVM-free
/// SwiftPM test target, so the refusal is proven without a simulator.
final class ViewerSecurityTests: XCTestCase {
    func testTheRefusalMessageIsTheOneEveryViewerShows() {
        XCTAssertEqual(
            ViewerRefusal.hostTooOld.message,
            "This host is running an old, insecure version. Update it."
        )
    }

    func testNoIdentityAndNoLongCodeIsRefused() {
        XCTAssertThrowsError(try ViewerSecurity.transport(paired: false, hasLegacyCode: false)) {
            XCTAssertEqual($0 as? ViewerRefusal, .hostTooOld)
        }
    }

    func testAPairedHostUsesDeviceTls() throws {
        XCTAssertEqual(
            try ViewerSecurity.transport(paired: true, hasLegacyCode: false),
            .deviceTLS
        )
    }

    func testALongCodeKeepsThePinnedTlsPath() throws {
        XCTAssertEqual(
            try ViewerSecurity.transport(paired: false, hasLegacyCode: true),
            .pinnedTLS,
            "a host saved before Compatibility was removed must keep its long-code pairing"
        )
        XCTAssertEqual(
            try ViewerSecurity.transport(paired: true, hasLegacyCode: true),
            .pinnedTLS
        )
    }

    func testATlsRecordFailureReadsAsAPlaintextHost() {
        XCTAssertTrue(ViewerSecurity.failedForMissingTLS(
            CoreDeviceError.tls("received an invalid record")
        ))
        XCTAssertFalse(ViewerSecurity.failedForMissingTLS(
            CoreDeviceError.tls("received fatal alert: certificate_required")
        ))
        XCTAssertFalse(ViewerSecurity.failedForMissingTLS(
            CoreDeviceError.tls("invalid peer certificate: UnknownIssuer")
        ))
        XCTAssertFalse(ViewerSecurity.failedForMissingTLS(
            CoreDeviceError.pairing("not this device")
        ))
    }
}
