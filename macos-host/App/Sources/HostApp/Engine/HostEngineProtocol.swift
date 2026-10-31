import Foundation
import OynaHostKit

/// What the menu bar shows and what the engine object must support. Part A is
/// an in-process adapter over OynaHostKit; Part B swaps in the Rust engine
/// behind the same protocol (01-B1), so the UI never learns which one runs.
public protocol HostEngine: AnyObject {
    var onChange: ((EngineStatus) -> Void)? { get set }
    var status: EngineStatus { get }
    func start(_ configuration: EngineConfiguration) throws
    func stop()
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
    public var port: UInt16 = 5901
    public var serviceName: String = "Oyna Host"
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
        return base.appendingPathComponent("dev.oyna.hostapp/device", isDirectory: true)
    }
}
