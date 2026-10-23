import Foundation

struct DiscoveredHost: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let serviceName: String
    let domain: String
    let paired: Bool
}
