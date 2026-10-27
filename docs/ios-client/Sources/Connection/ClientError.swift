import Foundation

enum ClientError: Error, LocalizedError, Sendable {
    case message(String)
    case video(String, Int32)
    case pairing
    case timeout
    case authentication
    /// The host closed before an OPA2 reply: it may only support the legacy OPA1
    /// PIN handshake. Pairing v2 never falls back on its own, so the UI must ask
    /// (design 2.8).
    case legacyPairingRequired

    var errorDescription: String? {
        switch self {
        case .message(let message): message
        case .video(let operation, let status): "\(operation) failed (\(status))."
        case .pairing: "Pair this host first, or select Compatibility for an older host."
        case .timeout: "The host stopped responding."
        case .authentication: "The secure connection was rejected. Check the pairing key and the host's security mode."
        case .legacyPairingRequired:
            "This host may only support legacy pairing. Allow legacy PIN pairing for this host and try again."
        }
    }
}
