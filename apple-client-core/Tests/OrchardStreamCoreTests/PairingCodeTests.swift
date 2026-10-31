import Foundation
import CryptoKit
import Testing
@testable import OrchardStreamCore

struct PairingCodeTests {
    @Test func pinsAreNoLongerAPairingCode() {
        // PIN pairing was removed: a 6-digit PIN must never parse into a credential,
        // whatever token it would once have hashed to.
        for pin in ["123456", " 482190\n", "000000"] {
            #expect(PairingCode.parse(pin) == nil)
            #expect(PairingCode.key(from: pin) == nil)
        }
    }

    @Test func legacyBase64KeyParsesCorrectly() {
        let dummyKey = Data(repeating: 0x42, count: 64)
        let base64 = dummyKey.base64EncodedString()
        let parsed = PairingCode.parse(base64)
        #expect(parsed != nil)
        guard let parsed else { return }
        #expect(parsed.certificatePin == Data(dummyKey.prefix(32)))
        #expect(parsed.clientToken == Data(dummyKey.suffix(32)))
    }

    @Test func malformedCodeReturnsNil() {
        #expect(PairingCode.parse("12345") == nil) // 5 digits
        #expect(PairingCode.parse("1234567") == nil) // 7 digits
        #expect(PairingCode.parse("12a456") == nil) // non-digit
        #expect(PairingCode.parse("invalid-base64") == nil)
    }
}
