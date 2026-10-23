import Foundation
import Observation

@MainActor @Observable
final class HostLibrary {
    private(set) var hosts: [SavedHost] = []
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        if let data = defaults.data(forKey: "savedHosts"), let hosts = try? JSONDecoder().decode([SavedHost].self, from: data) {
            self.hosts = hosts
        }
    }

    func save(_ host: SavedHost) throws {
        var updated = hosts.filter { $0.id != host.id }
        updated.insert(host, at: 0)
        defaults.set(try JSONEncoder().encode(updated), forKey: "savedHosts")
        hosts = updated
    }

    func remove(_ id: UUID) throws {
        try PairingStore.delete(id: id)
        let updated = hosts.filter { $0.id != id }
        defaults.set(try JSONEncoder().encode(updated), forKey: "savedHosts")
        hosts = updated
    }
}
