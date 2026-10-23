import Foundation

enum ClientError: Error, LocalizedError, Sendable {
    case message(String)
    case video(String, Int32)
    case pairing
    case timeout
    case authentication

    var errorDescription: String? {
        switch self {
        case .message(let message): message
        case .video(let operation, let status): "\(operation) failed (\(status))."
        case .pairing: "Pair this host first, or select Compatibility for an older host."
        case .timeout: "The host stopped responding."
        case .authentication: "The secure connection was rejected. Check the pairing key and the host's security mode."
        }
    }
}
