import Foundation
import OynaHostKit

/// A viewer that is currently receiving this Mac's screen.
public struct ViewerSession: Equatable, Identifiable {
    /// The connection's address: the id, never shown as a name.
    public let peer: String
    public let canControl: Bool
    public let startedAt: Date
    /// The trust record's name, once the engine has said who this is.
    public var name: String?
    /// How the viewer was let in: "mine", "saved", "once" or "guest".
    public var kind: String = "guest"
    /// Set once `name` and `kind` are known.
    public var identified = false
    /// The paired device's 32-byte key, once identified; nil for a visitor.
    /// The device list matches it to a card to say "Connected now".
    public var publicKey: Data?

    /// What the banner and the list call this viewer.
    public var displayName: String {
        if let name, !name.isEmpty { return name }
        return L("viewer.guest", "A guest")
    }

    public var id: String { peer }

    /// A paired device can be sent files; a visitor cannot.
    public var canSendFiles: Bool { identified && (kind == "mine" || kind == "saved") }

    public init(peer: String, canControl: Bool, startedAt: Date = Date()) {
        self.peer = peer
        self.canControl = canControl
        self.startedAt = startedAt
    }

    public var accessLabel: String { canControl ? "control" : "watch only" }
}

/// Why files could not be offered to the connected device.
public enum SendFilesFailure: Error {
    /// No paired device is connected.
    case noDevice
    /// Files are already on their way.
    case busy
}

/// What the menu bar shows and what the engine object must support. Part A is
/// an in-process adapter over OynaHostKit; Part B swaps in the Rust engine
/// behind the same protocol (01-B1), so the UI never learns which one runs.
public protocol HostEngine: AnyObject {
    var onChange: ((EngineStatus) -> Void)? { get set }
    /// Session start/end, for the banner and the viewer count.
    var onViewers: (([ViewerSession]) -> Void)? { get set }
    var status: EngineStatus { get }
    var viewers: [ViewerSession] { get }
    var isPaused: Bool { get }

    /// This Mac's public key while the host runs (plan 02 login-window trust).
    var publicKey: Data? { get }
    /// This Mac's advertising key while the host runs (plan 02; secret).
    var advertisingKey: Data? { get }
    /// Trusts the login-window helper this Mac installed, without a handshake.
    func addLocalSibling(peerKey: Data, name: String) throws
    /// Removes a device through the running engine, which keeps its own copy
    /// of the trust store: drops a Saved one, revokes one of My Devices, and
    /// ends its open session. `nil` when the host is not running, so the
    /// caller changes the store on disk instead.
    func forgetDevice(publicKey: Data) throws -> Bool?
    /// Changes a device's permissions, ask-each-time or nickname through the
    /// running engine. `nil` when the host is not running.
    func editDevice(publicKey: Data, _ edit: TrustedDeviceStore.RunningEdit) throws -> Bool?

    /// A viewer finished sending files; `names` are the saved file names.
    var onFilesReceived: ((String, UInt16, [String]) -> Void)? { get set }
    /// Files sent with `sendFiles` arrived (`true`) or not; the sentence names
    /// the device ("Sent 2 files to Abu's iPhone.").
    var onFilesSent: ((Bool, String) -> Void)? { get set }
    /// Offers files to the connected paired device and returns its name. The
    /// result arrives through `onFilesSent`.
    func sendFiles(_ urls: [URL]) throws -> String

    func start(_ configuration: EngineConfiguration) throws
    func stop()
    func setPaused(_ paused: Bool)
    /// Opens a two-minute pairing offer and returns when it expires.
    func openPairingOffer() throws -> Date
    /// The QR code for the open scan offer, or `nil` when there is none. It
    /// changes every 30 seconds.
    ///
    /// A second way to pair beside the six digits: a phone that scans it proves
    /// it holds the offer's secret, so nobody compares anything by eye.
    func scanOfferQr() -> QrModules?
    /// Opens a scan offer and returns its first code, or `nil` when the host
    /// cannot make one. `scanOfferQr()` then returns the rotated code.
    func openScanOffer() -> QrModules?
    /// Closes the scan offer, so a code still on screen stops working.
    func closeScanOffer()
}

public enum EngineStatus: Equatable {
    case stopped
    case running(port: UInt16)
    case failed(String)

    public var label: String {
        switch self {
        case .stopped: return "Stopped"
        case .running(let port): return "Serving on port \(port)"
        case .failed(let reason): return "Failed: \(reason)"
        }
    }
}

/// Everything the app decides that the engine needs. Keeping it a value type
/// means a restart is just `stop()` followed by `start(newConfiguration)`.
public struct EngineConfiguration: Equatable {
    public static let defaultPort: UInt16 = 5901

    public var port: UInt16 = Self.defaultPort
    public var serviceName: String = DeviceName.thisMac
    public var maxViewers: Int = 4
    public var requireConsent: Bool = true
    /// Where the device identity and trusted devices live. Shared with the CLI
    /// so pairings survive switching between the app and `oyna-host`.
    public var deviceDirectory: URL

    public init(deviceDirectory: URL) {
        self.deviceDirectory = deviceDirectory
    }
}

/// Location of the shared identity directory: the same `device` folder the
/// CLI gets from `--device-dir`, so a device paired with one is trusted by the
/// other.
public enum HostIdentity {
    public static func defaultDeviceDirectory() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory,
                                            in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent("Library/Application Support", isDirectory: true)
        let newDir = base.appendingPathComponent("oyna.abugeek.macos/device", isDirectory: true)
        let legacyDir = base.appendingPathComponent("dev.oyna.hostapp/device", isDirectory: true)
        let fm = FileManager.default
        if !fm.fileExists(atPath: newDir.path) && fm.fileExists(atPath: legacyDir.path) {
            try? fm.createDirectory(at: newDir.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? fm.copyItem(at: legacyDir, to: newDir)
        }
        return newDir
    }
}
