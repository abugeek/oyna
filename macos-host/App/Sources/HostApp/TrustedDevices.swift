import Foundation
import OynaStreamCore

/// One entry in this Mac's trusted-device group, shaped for display.
public struct TrustedDevice: Identifiable, Equatable {
    public let name: String
    public let platform: String
    /// `true` when this Mac paired the device directly, `false` when it was
    /// introduced by an already-trusted device.
    public let pairedDirectly: Bool
    public let canControl: Bool
    public let publicKey: Data

    public var id: Data { publicKey }

    public var originLabel: String { pairedDirectly ? "Paired here" : "Introduced" }
    public var accessLabel: String { canControl ? "View and control" : "View only" }
}

public enum TrustedDeviceStore {
    public enum Failure: Error, CustomStringConvertible {
        case open(String)

        public var description: String {
            switch self {
            case .open(let reason): return "cannot open the device store: \(reason)"
            }
        }
    }

    /// Opens a short-lived `CoreDevice` for the store at `directory`.
    ///
    /// Per call rather than held for the app's lifetime: the running engine has
    /// its own handle on the same directory, and two long-lived handles on the
    /// same key files is how stores get corrupted.
    private static func open(_ directory: URL) throws -> CoreDevice {
        try FileManager.default.createDirectory(at: directory,
                                                withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        do {
            return try CoreDevice(dataDir: directory)
        } catch {
            throw Failure.open("\(error)")
        }
    }

    public static func list(at directory: URL) throws -> [TrustedDevice] {
        let device = try open(directory)
        return try device.core.trustedDevices().map {
            TrustedDevice(name: $0.name.isEmpty ? "Unnamed device" : $0.name,
                          platform: label(for: $0.platform),
                          pairedDirectly: $0.introducedBy == nil,
                          canControl: $0.permissions.control,
                          publicKey: $0.publicKey)
        }
    }

    public static func revoke(_ device: TrustedDevice, at directory: URL) throws {
        let core = try open(directory)
        _ = try core.core.revoke(publicKey: device.publicKey)
    }

    private static func label(for platform: Platform) -> String {
        switch platform {
        case .windows: return "Windows"
        case .macOs: return "Mac"
        case .ios: return "iPhone or iPad"
        case .android: return "Android"
        case .linux: return "Linux"
        case .unknown: return "Unknown"
        }
    }
}
