import Foundation
import OynaStreamCore

enum ClientError: Error, LocalizedError, Sendable {
    case message(String)
    case video(String, Int32)
    case pairing
    case timeout
    case authentication
    /// The host offers no authenticated transport (plan 13 SEC1).
    case insecureHost
    /// A one-time visit ended before the other person let it in.
    case notAllowed

    var errorDescription: String? {
        switch self {
        case .message(let message): message
        case .video(let operation, let status): "\(operation) failed (\(status))."
        case .pairing: String(localized: "Pair this host first.")
        case .timeout: String(localized: "The host stopped responding.")
        case .authentication: String(localized: "The secure connection was rejected. Check the pairing key and the host's security mode.")
        case .insecureHost: ViewerRefusal.hostTooOld.message
        case .notAllowed: String(localized: "They didn't allow it.")
        }
    }
}
