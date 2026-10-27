import Foundation
import CryptoKit

/// A parsed pairing credential supporting either a 6-digit numeric PIN
/// or a legacy 64-byte base64 pairing token.
public struct ParsedPairingKey {
    public let certificatePin: Data
    public let clientToken: Data
    public let isPin: Bool

    public init(certificatePin: Data, clientToken: Data, isPin: Bool) {
        self.certificatePin = certificatePin
        self.clientToken = clientToken
        self.isPin = isPin
    }
}

/// A SHA-256 certificate pin plus a 256-bit client token, or a 6-digit PIN. Never log or persist in preferences.
public enum PairingCode {
    public static func parse(_ code: String) -> ParsedPairingKey? {
        let value = code.trimmingCharacters(in: .whitespacesAndNewlines)
        if value.count == 6 && value.allSatisfy({ $0.isNumber }) {
            let input = "orchardpane-token-pin:" + value
            let token = Data(SHA256.hash(data: Data(input.utf8)))
            return ParsedPairingKey(certificatePin: Data(repeating: 0, count: 32), clientToken: token, isPin: true)
        }
        guard let key = Data(base64Encoded: value), key.count == 64 else { return nil }
        return ParsedPairingKey(certificatePin: Data(key.prefix(32)), clientToken: Data(key.suffix(32)), isPin: false)
    }

    public static func key(from code: String) -> Data? {
        guard let parsed = parse(code) else { return nil }
        return parsed.certificatePin + parsed.clientToken
    }
}

