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

    var errorDescription: String? {
        switch self {
        case .message(let message): message
        case .video(let operation, let status): "\(operation) failed (\(status))."
        case .pairing: "Pair this host first."
        case .timeout: "The host stopped responding."
        case .authentication: "The secure connection was rejected. Check the pairing key and the host's security mode."
        case .insecureHost: ViewerRefusal.hostTooOld.message
        }
    }
}
