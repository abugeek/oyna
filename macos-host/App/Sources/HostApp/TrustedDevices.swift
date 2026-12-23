import Foundation
import OynaStreamCore

/// Which tier a remembered device belongs to (task 27).
public enum DeviceTier: Equatable, Hashable {
    case mine
    case saved
}

/// One entry in this Mac's My Devices or Saved list, shaped for display.
public struct TrustedDevice: Identifiable, Equatable, Hashable {
    public let name: String
    public let nickname: String?
    public let platform: String
    public let platformRaw: Platform
    public let tier: DeviceTier
    /// `true` when this Mac paired the device directly, `false` when it was
    /// introduced by an already-paired My Device.
    public let pairedDirectly: Bool
    public let canView: Bool
    public let canControl: Bool
    public let canClipboard: Bool
    public let canFiles: Bool
    public let askEachTime: Bool
    public let lastSeen: UInt64
    public let publicKey: Data
    /// The device said how to wake it, so it can be woken while it sleeps.
    public let canWake: Bool

    public var id: Data { publicKey }

    /// The id every Oyna app knows this device by (`DeviceID`).
    public var deviceID: String { DeviceID.of(publicKey: publicKey) }

    public var displayName: String {
        let trimmed = nickname?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !trimmed.isEmpty { return trimmed }
        return name.isEmpty ? L("devices.unnamed", "Unnamed device") : name
    }

    public var originLabel: String {
        pairedDirectly ? L("devices.origin_paired", "Paired here") : L("devices.origin_introduced", "Introduced")
    }

    public var accessLabel: String {
        canControl ? L("devices.access_control", "View and control") : L("devices.access_view_only", "View only")
    }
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

    private static let staleKeepKey = "oyna.abugeek.macos.staleKeepAt"
    private static let staleReviewSeconds: TimeInterval = 90 * 24 * 60 * 60

    /// Opens a short-lived `CoreDevice` for the store at `directory`.
    ///
    /// Per call rather than held for the app's lifetime; only Drop keeps one.
    /// The running engine has its own handle on the same directory, and picks
    /// up what is saved here before it next trusts anyone.
    static func open(_ directory: URL) throws -> CoreDevice {
        try FileManager.default.createDirectory(at: directory,
                                                withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        let useFileStore = ProcessInfo.processInfo.environment["OYNA_FILE_KEYSTORE"] != nil
            || UserDefaults.standard.bool(forKey: "oyna.fileKeystore")
        do {
            return try CoreDevice(
                dataDir: directory,
                deviceName: DeviceName.thisMac,
                forceFileKeyStore: useFileStore
            )
        } catch {
            throw Failure.open("\(error)")
        }
    }

    public static func list(at directory: URL) throws -> [TrustedDevice] {
        let device = try open(directory)
        let mine = try device.core.myDevices().map(map)
        let saved = try device.core.savedDevices().map(map)
        return mine + saved
    }

    public static func myDevices(at directory: URL) throws -> [TrustedDevice] {
        let device = try open(directory)
        return try device.core.myDevices().map(map)
    }

    public static func savedDevices(at directory: URL) throws -> [TrustedDevice] {
        let device = try open(directory)
        return try device.core.savedDevices().map(map)
    }

    /// Read all three lists and the limit from one short-lived store handle.
    static func snapshot(at directory: URL) throws -> (mine: [TrustedDevice], saved: [TrustedDevice],
                                                       stale: [TrustedDevice], softCap: Int) {
        let device = try open(directory)
        return (try device.core.myDevices().map(map), try device.core.savedDevices().map(map),
                try staleMyDevices(device), Int(device.core.myDevicesSoftCap()))
    }

    public static func staleMyDevices(at directory: URL) throws -> [TrustedDevice] {
        try staleMyDevices(open(directory))
    }

    private static func staleMyDevices(_ device: CoreDevice) throws -> [TrustedDevice] {
        let kept = keptTimestamps()
        let now = Date().timeIntervalSince1970
        return try device.core.staleMyDevices().compactMap { entry in
            let hex = hexKey(entry.publicKey)
            if let keptAt = kept[hex], now - keptAt < staleReviewSeconds {
                return nil
            }
            return map(entry)
        }
    }

    public static func keepStaleDevices(_ devices: [TrustedDevice]) {
        var kept = keptTimestamps()
        let now = Date().timeIntervalSince1970
        for device in devices {
            kept[hexKey(device.publicKey)] = now
        }
        UserDefaults.standard.set(kept, forKey: staleKeepKey)
    }

    public static func myDevicesSoftCap(at directory: URL) -> Int {
        guard let device = try? open(directory) else { return 8 }
        return Int(device.core.myDevicesSoftCap())
    }

    public static func myDevicesCount(at directory: URL) -> Int {
        (try? myDevices(at: directory).count) ?? 0
    }

    public static func promoteToMine(_ publicKey: Data, at directory: URL) throws {
        let device = try open(directory)
        _ = try device.core.promoteToMine(publicKey: publicKey)
    }

    /// Sends a sleeping device its magic packet. Blocks about 200 ms.
    public static func wake(_ publicKey: Data, at directory: URL) throws -> UInt32 {
        let device = try open(directory)
        return try device.core.wakeDevice(publicKey: publicKey)
    }

    /// Set by the menu-bar host: removes a device through the running engine
    /// and answers `nil` when it is not running. The engine holds its own
    /// copy of the trust store, so a removal made only on disk was ignored
    /// until a restart, and could be written over.
    nonisolated(unsafe) public static var runningHostForget: ((Data) throws -> Bool?)?

    /// A change to one device that the running engine must make itself, for
    /// the same reason as `runningHostForget`.
    public enum RunningEdit {
        case permissions(UInt8)
        case askEachTime(Bool)
        case nickname(String?)
    }

    /// Set by the menu-bar host: applies an edit through the running engine.
    /// `nil` when it is not running, so the store on disk is changed instead.
    nonisolated(unsafe) public static var runningHostEdit: ((Data, RunningEdit) throws -> Bool?)?

    public static func removeSavedDevice(_ publicKey: Data, at directory: URL) throws {
        if try runningHostForget?(publicKey) != nil { return }
        let device = try open(directory)
        try device.core.removeSavedDevice(publicKey: publicKey)
    }

    public static func revoke(_ device: TrustedDevice, at directory: URL) throws {
        if try runningHostForget?(device.publicKey) != nil { return }
        let core = try open(directory)
        if device.tier == .saved {
            try core.core.removeSavedDevice(publicKey: device.publicKey)
        } else {
            _ = try core.core.revoke(publicKey: device.publicKey)
        }
    }

    public static func setAskEachTime(_ publicKey: Data, ask: Bool, at directory: URL) throws {
        if try runningHostEdit?(publicKey, .askEachTime(ask)) != nil { return }
        let device = try open(directory)
        try device.core.setAskEachTime(publicKey: publicKey, ask: ask)
    }

    public static func setPermissions(
        _ publicKey: Data,
        view: Bool,
        control: Bool,
        clipboard: Bool,
        files: Bool,
        at directory: URL
    ) throws {
        let bits: UInt8 = (view ? 1 : 0) | (control ? 2 : 0) | (clipboard ? 4 : 0) | (files ? 8 : 0)
        if try runningHostEdit?(publicKey, .permissions(bits)) != nil { return }
        let device = try open(directory)
        let permissions = Permissions(
            view: view,
            control: control,
            clipboard: clipboard,
            files: files
        )
        try device.core.setPermissions(publicKey: publicKey, permissions: permissions)
    }

    public static func setNickname(_ publicKey: Data, nickname: String?, at directory: URL) throws {
        let trimmed = nickname?.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolved = (trimmed?.isEmpty == false) ? trimmed : nil
        if try runningHostEdit?(publicKey, .nickname(resolved)) != nil { return }
        let device = try open(directory)
        try device.core.setDeviceNickname(publicKey: publicKey, nickname: resolved)
    }

    public static func deviceName(at directory: URL) -> String {
        guard let device = try? open(directory) else { return DeviceName.thisMac }
        let name = device.core.deviceName().trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? DeviceName.thisMac : name
    }

    public static func hasChosenName(at directory: URL) -> Bool {
        (try? open(directory).core.hasChosenName()) ?? false
    }

    public static func setDeviceName(_ name: String, at directory: URL) throws {
        let device = try open(directory)
        try device.core.setDeviceName(name: name)
    }

    private static func map(_ entry: OynaStreamCore.TrustedDevice) -> TrustedDevice {
        TrustedDevice(
            name: entry.name.isEmpty ? L("devices.unnamed", "Unnamed device") : entry.name,
            nickname: entry.nickname,
            platform: label(for: entry.platform),
            platformRaw: entry.platform,
            tier: entry.kind == .personal ? .mine : .saved,
            pairedDirectly: entry.introducedBy == nil,
            canView: entry.permissions.view,
            canControl: entry.permissions.control,
            canClipboard: entry.permissions.clipboard,
            canFiles: entry.permissions.files,
            askEachTime: entry.askEachTime,
            lastSeen: entry.lastSeen,
            publicKey: entry.publicKey,
            canWake: entry.canWake
        )
    }

    private static func keptTimestamps() -> [String: TimeInterval] {
        UserDefaults.standard.dictionary(forKey: staleKeepKey) as? [String: TimeInterval] ?? [:]
    }

    private static func hexKey(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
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
