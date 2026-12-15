import Foundation

/// What the Home Screen widgets know about saved devices: a name to show and
/// an id to open. No addresses or keys leave the app's own storage.
struct SharedDevice: Codable, Hashable, Identifiable, Sendable {
    let id: UUID
    let name: String
    let lastUsed: Date?
}

/// The app writes, the widget extension reads, through the shared app group.
enum SharedDevices {
    static let appGroup = "group.oyna.abugeek"
    private static let key = "widgetDevices"
    /// The widgets show at most this many.
    static let limit = 4

    static var defaults: UserDefaults? { UserDefaults(suiteName: appGroup) }

    static func store(_ devices: [SharedDevice]) {
        let sorted = devices
            .sorted { ($0.lastUsed ?? .distantPast) > ($1.lastUsed ?? .distantPast) }
            .prefix(limit)
        guard let data = try? JSONEncoder().encode(Array(sorted)) else { return }
        defaults?.set(data, forKey: key)
    }

    static func load() -> [SharedDevice] {
        guard let data = defaults?.data(forKey: key),
              let devices = try? JSONDecoder().decode([SharedDevice].self, from: data)
        else { return [] }
        return devices
    }

    /// `oyna://open?device=<uuid>`: what a widget tap opens.
    static func openURL(for id: UUID) -> URL {
        var parts = URLComponents()
        parts.scheme = "oyna"
        parts.host = "open"
        parts.queryItems = [URLQueryItem(name: "device", value: id.uuidString)]
        return parts.url!
    }

    /// The device a widget tap asked for, or nil for any other link.
    static func deviceToOpen(from url: URL) -> UUID? {
        guard url.scheme == "oyna", url.host == "open",
              let value = URLComponents(url: url, resolvingAgainstBaseURL: false)?
                .queryItems?.first(where: { $0.name == "device" })?.value
        else { return nil }
        return UUID(uuidString: value)
    }
}
