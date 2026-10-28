import CryptoKit
import Foundation
import Testing

@testable import OrchardStreamCore

struct PairingCodeTests {
    @Test func pinDerivesExpectedTokenAndIdentifiesAsPin() {
        let pin = "123456"
        let parsed = PairingCode.parse(pin)
        #expect(parsed != nil)
        guard let parsed else { return }
        #expect(parsed.isPin == true)
        #expect(parsed.clientToken.count == 32)

        let expectedInput = "orchardpane-token-pin:" + pin
        let expectedToken = Data(SHA256.hash(data: Data(expectedInput.utf8)))
        #expect(parsed.clientToken == expectedToken)
    }

    @Test func legacyBase64KeyParsesCorrectly() {
        let dummyKey = Data(repeating: 0x42, count: 64)
        let base64 = dummyKey.base64EncodedString()
        let parsed = PairingCode.parse(base64)
        #expect(parsed != nil)
        guard let parsed else { return }
        #expect(parsed.isPin == false)
        #expect(parsed.certificatePin == Data(dummyKey.prefix(32)))
        #expect(parsed.clientToken == Data(dummyKey.suffix(32)))
    }

    @Test func malformedCodeReturnsNil() {
        #expect(PairingCode.parse("12345") == nil)  // 5 digits
        #expect(PairingCode.parse("1234567") == nil)  // 7 digits
        #expect(PairingCode.parse("12a456") == nil)  // non-digit
        #expect(PairingCode.parse("invalid-base64") == nil)
    }
}
