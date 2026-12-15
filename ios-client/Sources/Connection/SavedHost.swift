import Foundation

struct SavedHost: Codable, Identifiable, Equatable {
    var id: UUID
    var name: String
    var settings: ConnectionSettings
    var publicKey: Data? = nil
    /// When a session to it last opened; nil when never.
    var lastUsed: Date? = nil
}
