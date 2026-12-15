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
        SessionActivityController.publish(self.hosts)
    }

    func save(_ host: SavedHost) throws {
        var host = host
        // A settings save keeps the stamp of the last session.
        if host.lastUsed == nil { host.lastUsed = hosts.first(where: { $0.id == host.id })?.lastUsed }
        // Repoint an existing endpoint at the newest settings and pairing key
        // instead of accumulating a new entry on every launch with arguments.
        let duplicates = hosts.filter {
            $0.id != host.id && $0.settings.host == host.settings.host
                && $0.settings.port == host.settings.port
                && $0.settings.serviceName == host.settings.serviceName
        }
        var updated = hosts.filter { $0.id != host.id && !duplicates.contains($0) }
        updated.insert(host, at: 0)
        defaults.set(try JSONEncoder().encode(updated), forKey: "savedHosts")
        hosts = updated
        OynaShortcuts.updateAppShortcutParameters()
        SessionActivityController.publish(updated)
    }

    /// Stamps a saved host as just used, so it sorts first and says "today".
    func markUsed(_ id: UUID, at date: Date = .now) {
        guard var host = hosts.first(where: { $0.id == id }) else { return }
        host.lastUsed = date
        try? save(host)
    }

    func remove(_ id: UUID) throws {
        try PairingStore.delete(id: id)
        let updated = hosts.filter { $0.id != id }
        defaults.set(try JSONEncoder().encode(updated), forKey: "savedHosts")
        hosts = updated
        OynaShortcuts.updateAppShortcutParameters()
        SessionActivityController.publish(updated)
    }
}
