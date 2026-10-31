import Foundation
import CryptoKit

/// A parsed long pairing code: a certificate pin and a client token.
public struct ParsedPairingKey {
    public let certificatePin: Data
    public let clientToken: Data

    public init(certificatePin: Data, clientToken: Data) {
        self.certificatePin = certificatePin
        self.clientToken = clientToken
    }
}

/// A SHA-256 certificate pin plus a 256-bit client token. Never log or persist in preferences.
///
/// 6-digit PIN pairing was removed: its client accepted any server certificate and its
/// token was a fast hash of the PIN. A PIN is not valid base64 of 64 bytes, so it parses
/// to `nil` like any other malformed code.
public enum PairingCode {
    public static func parse(_ code: String) -> ParsedPairingKey? {
        let value = code.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let key = Data(base64Encoded: value), key.count == 64 else { return nil }
        return ParsedPairingKey(certificatePin: Data(key.prefix(32)), clientToken: Data(key.suffix(32)))
    }

    public static func key(from code: String) -> Data? {
        guard let parsed = parse(code) else { return nil }
        return parsed.certificatePin + parsed.clientToken
    }
}

