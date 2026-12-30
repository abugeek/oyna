import XCTest
import Network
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

    func testPinnedLoginHintExpiresAndCannotMoveToAnotherEndpointOrPin() async {
        let hint = PinnedLoginHint()
        let address = NWEndpoint.hostPort(host: "127.0.0.1", port: 5901)
        let other = NWEndpoint.hostPort(host: "127.0.0.1", port: 5902)
        let pin = [UInt8](repeating: 1, count: 32)
        let now = ContinuousClock.now
        let empty = await hint.matches(address, fingerprint: pin, now: now)
        XCTAssertFalse(empty)
        await hint.record(address, fingerprint: pin, now: now)
        let moved = await hint.matches(other, fingerprint: pin, now: now)
        let rotated = await hint.matches(address, fingerprint: [UInt8](repeating: 2, count: 32), now: now)
        let hit = await hint.matches(address, fingerprint: pin, now: now + .seconds(59))
        let expired = await hint.matches(address, fingerprint: pin, now: now + .seconds(60))
        XCTAssertFalse(moved)
        XCTAssertFalse(rotated)
        XCTAssertTrue(hit)
        XCTAssertFalse(expired)
    }
}
