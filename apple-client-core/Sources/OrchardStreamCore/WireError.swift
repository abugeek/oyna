import Foundation

public enum WireError: Error, LocalizedError, Sendable {
    case malformed(String)
    case rejected(UInt8)

    public var errorDescription: String? {
        switch self {
        case .malformed(let reason): "Invalid OPV1 stream: \(reason)"
        case .rejected(let status):
            switch status {
            case 1: "The host is busy."
            case 2: "The host does not support the requested codec."
            default: "The host rejected the connection (status \(status))."
            }
        }
    }
}
