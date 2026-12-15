import Foundation
import OynaStreamCore

struct SavedHost: Codable, Identifiable, Equatable {
    var id: UUID
    var name: String
    var settings: ConnectionSettings
    var publicKey: Data? = nil
    /// When a session to it last opened; nil when never.
    var lastUsed: Date? = nil

    /// The id every Oyna app knows this device by (`DeviceID`); nil until the
    /// device is paired and its key is known.
    var deviceID: String? { publicKey.map { DeviceID.of(publicKey: $0) } }
}
