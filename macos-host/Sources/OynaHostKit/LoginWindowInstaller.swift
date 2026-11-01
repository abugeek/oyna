import Foundation

/// Installs and removes the login-window helper (plan 02).
///
/// The helper is the same Oyna Host binary in `--login-window` mode, started by
/// launchd in the `LoginWindow` session while nobody is signed in. This type
/// owns the two things that must be exactly right: the launchd property list
/// and a root-owned identity directory the signed-in user cannot read.
///
/// It writes through a `root` URL so tests can point it at a temporary tree; the
/// privileged daemon passes `/`.
public struct LoginWindowInstaller {
    /// launchd label. Changing it orphans an installed agent.
    public static let label = "dev.oyna.hostapp.loginwindow"

    /// Where launchd reads the job from.
    public static let plistPath = "/Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist"

    /// The helper's own identity. Root-owned and 0700: a signed-in user must not
    /// be able to replace the key that watches the login screen.
    public static let identityDirectory = "/Library/Application Support/Oyna/loginwindow"

    /// Where the helper's output goes.
    public static let logDirectory = "/Library/Logs/Oyna"

    /// Filesystem root, injectable for tests.
    public let root: URL

    public init(root: URL = URL(fileURLWithPath: "/")) {
        self.root = root
    }

    /// The property list launchd needs. Pure, so a test pins every key.
    public static func plist(binary: URL, identityDirectory: URL, logDirectory: URL) -> Data {
        let arguments = [binary.path, "--login-window", "--device-dir", identityDirectory.path]
        let log = logDirectory.appendingPathComponent("loginwindow.log").path
        let body: [String: Any] = [
            "Label": label,
            "ProgramArguments": arguments,
            // Only the loginwindow session: launchd starts it when the login
            // screen appears and stops it when a user signs in.
            "LimitLoadToSessionType": "LoginWindow",
            "RunAtLoad": true,
            "KeepAlive": true,
            "StandardOutPath": log,
            "StandardErrorPath": log,
        ]
        return (try? PropertyListSerialization.data(fromPropertyList: body, format: .xml, options: 0))
            ?? Data()
    }

    /// Installs the agent and prepares its identity directory.
    ///
    /// - Parameter binary: the Oyna Host executable inside the app bundle.
    /// - Returns: the plist it wrote.
    /// - Throws: when the binary is missing, not executable, or a write fails.
    public func install(binary: URL) throws -> URL {
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: binary.path, isDirectory: &isDirectory),
              !isDirectory.boolValue,
              FileManager.default.isExecutableFile(atPath: binary.path)
        else {
            throw InstallError.missingBinary(binary.path)
        }

        let identity = path(Self.identityDirectory)
        try createDirectory(identity, permissions: 0o700)
        try createDirectory(path(Self.logDirectory), permissions: 0o755)
        try createDirectory(path(Self.plistPath).deletingLastPathComponent(), permissions: 0o755)

        let data = Self.plist(
            binary: binary,
            identityDirectory: identity,
            logDirectory: path(Self.logDirectory)
        )
        guard !data.isEmpty else { throw InstallError.encoding }
        let plist = path(Self.plistPath)
        try data.write(to: plist, options: .atomic)
        // Ownership is set by the privileged daemon that calls this, not here:
        // chown needs root and the kit also runs in tests.
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o644],
            ofItemAtPath: plist.path
        )
        return plist
    }

    /// Removes the agent. The identity is kept unless `forgetIdentity` is set,
    /// so a reinstall keeps the pairing; deleting it forces a new one.
    public func remove(forgetIdentity: Bool = false) throws {
        let plist = path(Self.plistPath)
        if FileManager.default.fileExists(atPath: plist.path) {
            try FileManager.default.removeItem(at: plist)
        }
        if forgetIdentity {
            try? FileManager.default.removeItem(at: path(Self.identityDirectory))
        }
    }

    /// Whether the agent is installed.
    public var isInstalled: Bool {
        FileManager.default.fileExists(atPath: path(Self.plistPath).path)
    }

    // MARK: - helpers

    private func path(_ absolute: String) -> URL {
        root.appendingPathComponent(String(absolute.dropFirst()))
    }

    private func createDirectory(_ url: URL, permissions: Int) throws {
        var isDirectory: ObjCBool = false
        if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory) {
            guard isDirectory.boolValue else { throw InstallError.notADirectory(url.path) }
        } else {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        }
        try FileManager.default.setAttributes(
            [.posixPermissions: permissions],
            ofItemAtPath: url.path
        )
    }

    /// Why an install was refused.
    public enum InstallError: Error, CustomStringConvertible {
        case missingBinary(String)
        case notADirectory(String)
        case encoding

        public var description: String {
            switch self {
            case .missingBinary(let path): return "no executable at \(path)"
            case .notADirectory(let path): return "\(path) exists and is not a directory"
            case .encoding: return "could not encode the launchd property list"
            }
        }
    }
}
