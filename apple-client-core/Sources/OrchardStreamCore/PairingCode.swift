import Foundation

/// A SHA-256 certificate pin plus a 256-bit client token. Never log or persist in preferences.
public enum PairingCode {
    public static func key(from code: String) -> Data? {
        let value = code.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let key = Data(base64Encoded: value), key.count == 64 else { return nil }
        return key
    }
}
