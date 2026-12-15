import ActivityKit
import Foundation

/// The Live Activity of an open session: on the Lock Screen and in the
/// Dynamic Island while the person is controlling another device.
struct SessionActivityAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable, Sendable {
        /// `false` while the connection is being restored.
        var isLive: Bool
    }

    let deviceID: UUID
    let deviceName: String
    let startedAt: Date
}
