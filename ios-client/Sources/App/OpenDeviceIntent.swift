import AppIntents
import Foundation
import Observation

/// A saved device as Siri, Spotlight and Shortcuts see it.
struct SavedDeviceEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Device"
    static let defaultQuery = SavedDeviceQuery()

    let id: String
    let name: String

    var displayRepresentation: DisplayRepresentation {
        DisplayRepresentation(title: "\(name)", image: .init(systemName: "desktopcomputer"))
    }
}

/// Saved devices, the last used first, read straight from the app's list.
struct SavedDeviceQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [SavedDeviceEntity] {
        Self.saved().filter { identifiers.contains($0.id) }
    }

    func suggestedEntities() async throws -> [SavedDeviceEntity] {
        Self.saved()
    }

    static func saved() -> [SavedDeviceEntity] {
        guard let data = UserDefaults.standard.data(forKey: "savedHosts"),
              let hosts = try? JSONDecoder().decode([SavedHost].self, from: data)
        else { return [] }
        return hosts
            .sorted { ($0.lastUsed ?? .distantPast) > ($1.lastUsed ?? .distantPast) }
            .map { SavedDeviceEntity(id: $0.id.uuidString, name: $0.name) }
    }
}

/// "Open Mac mini in Oyna": brings the app forward and opens that device.
struct OpenDeviceIntent: AppIntent {
    static let title: LocalizedStringResource = "Open Device"
    static let description = IntentDescription("Opens one of your saved devices in Oyna.")
    static let openAppWhenRun = true

    @Parameter(title: "Device")
    var device: SavedDeviceEntity

    @MainActor
    func perform() async throws -> some IntentResult {
        DeviceOpenRequests.shared.pendingID = UUID(uuidString: device.id)
        return .result()
    }
}

struct OynaShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: OpenDeviceIntent(),
            phrases: [
                "Open \(\.$device) in \(.applicationName)",
                "Connect to \(\.$device) with \(.applicationName)",
            ],
            shortTitle: "Open Device",
            systemImageName: "desktopcomputer"
        )
    }
}

/// The device an intent asked for, until the app opens it.
@MainActor @Observable
final class DeviceOpenRequests {
    static let shared = DeviceOpenRequests()
    var pendingID: UUID?
}
