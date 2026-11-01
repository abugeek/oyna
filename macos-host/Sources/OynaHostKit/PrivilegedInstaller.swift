import Foundation

/// The privileged half of plan 02: install or remove the login-window helper.
///
/// Only `oyna-privileged` runs this as root. Everything here is injectable
/// (filesystem root, the process runner) so the same code is tested with a
/// temporary tree instead of `/`.
public struct PrivilegedInstaller {
    /// Length of an Ed25519 public key.
    public static let keyLength = 32

    public let root: URL
    public let binary: URL
    private let runner: any CommandRunning

    /// - Parameters:
    ///   - root: filesystem root; `/` in the daemon, a temporary tree in tests.
    ///   - binary: the `Oyna Host` executable inside the app bundle.
    ///   - runner: runs the binary to create the helper identity.
    public init(root: URL = URL(fileURLWithPath: "/"), binary: URL, runner: any CommandRunning = ProcessCommandRunner()) {
        self.root = root
        self.binary = binary
        self.runner = runner
    }

    /// What an install produced.
    public struct Installed: Equatable {
        /// The helper's 32-byte public key: the app pairs it as a local sibling.
        public let helperPublicKey: Data
        /// Where launchd reads the login-window job.
        public let plistPath: String
    }

    /// Installs the agent and creates the helper identity.
    ///
    /// Order matters: the identity exists before the plist, so the login window
    /// never starts a helper that has no key. A previous install is replaced,
    /// keeping the existing identity unless it cannot be opened.
    public func install(hostPublicKey: Data, advertisingKey: Data) throws -> Installed {
        guard hostPublicKey.count == Self.keyLength else {
            throw PrivilegedError.badHostKey(hostPublicKey.count)
        }
        guard advertisingKey.count == Self.keyLength else {
            throw PrivilegedError.badAdvertisingKey(advertisingKey.count)
        }
        try validateBinary()
        let installer = LoginWindowInstaller(root: root)
        let identity = installer.pathForIdentity
        try FileManager.default.createDirectory(
            at: identity,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: identity.path)

        // The Mac's advertising key goes in first: the identity is created
        // afterwards and reads it, so both advertisements resolve to one Mac.
        // Importing after the identity existed would (rightly) refuse to
        // replace the random key `load_or_create` had just made.
        _ = try runner.run(
            binary,
            ["--device-dir", identity.path, "--import-advertising-key", Self.hex(advertisingKey)]
        )
        // `--print-public-key` opens (and on a fresh directory creates) the
        // helper, seals its key with the file wrapping key (there is no user
        // Keychain at the login window), prints the key and exits.
        // `--file-keystore`: root creates this identity from a daemon with no
        // user Keychain, and the helper must be able to unseal it later in the
        // login-window session, where there is none either.
        let output = try runner.run(
            binary,
            ["--device-dir", identity.path, "--print-public-key", "--file-keystore"]
        )
        let helperKey = try Self.publicKey(fromHex: output)
        guard helperKey != hostPublicKey else {
            throw PrivilegedError.helperIsTheApp
        }
        let plist = try installer.install(binary: binary)
        // The helper reads this on every start and trusts the key with
        // `add_local_sibling` (plan 02 M2). Owner-only: it is the only record
        // of which user-session app may pair the helper without a comparison a
        // person cannot perform at the login window.
        let request = identity.appendingPathComponent("sibling-host.key")
        try hostPublicKey.write(to: request, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: request.path)
        return Installed(helperPublicKey: helperKey, plistPath: plist.path)
    }

    /// Removes the agent. The helper identity is kept unless `forgetIdentity`
    /// is set (a reinstall keeps the pairing; forgetting forces a new one).
    public func remove(forgetIdentity: Bool) throws {
        try LoginWindowInstaller(root: root).remove(forgetIdentity: forgetIdentity)
    }

    /// Refuses a path that could turn the request into an arbitrary launchd job.
    private func validateBinary() throws {
        let path = binary.resolvingSymlinksInPath().path
        guard path.contains(".app/Contents/MacOS/") else {
            throw PrivilegedError.binaryOutsideBundle(path)
        }
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory),
              !isDirectory.boolValue,
              FileManager.default.isExecutableFile(atPath: path)
        else {
            throw PrivilegedError.noBinary(path)
        }
    }

    /// Hex for the wire and for the helper's command line.
    public static func hex(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    /// Parses the 64 hex characters `--print-public-key` prints.
    public static func publicKey(fromHex text: String) throws -> Data {
        let hex = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hex.count == keyLength * 2 else { throw PrivilegedError.badHelperKeyOutput(hex) }
        var bytes = [UInt8]()
        bytes.reserveCapacity(keyLength)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else {
                throw PrivilegedError.badHelperKeyOutput(hex)
            }
            bytes.append(byte)
            index = next
        }
        return Data(bytes)
    }
}

extension LoginWindowInstaller {
    /// The identity directory as a real URL under this installer's root.
    var pathForIdentity: URL {
        root.appendingPathComponent(String(Self.identityDirectory.dropFirst()))
    }
}

/// Why a privileged request was refused.
public enum PrivilegedError: Error, CustomStringConvertible, Equatable {
    case badHostKey(Int)
    case badAdvertisingKey(Int)
    case binaryOutsideBundle(String)
    case noBinary(String)
    case badHelperKeyOutput(String)
    case helperIsTheApp

    public var description: String {
        switch self {
        case .badHostKey(let count):
            return "the host key must be 32 bytes, not \(count)"
        case .badAdvertisingKey(let count):
            return "the advertising key must be 32 bytes, not \(count)"
        case .binaryOutsideBundle(let path):
            return "refusing to run \(path): not an executable inside an app bundle"
        case .noBinary(let path):
            return "\(path) is missing or not executable"
        case .badHelperKeyOutput(let text):
            return "the helper did not print a 32-byte key: \(text.prefix(80))"
        case .helperIsTheApp:
            return "the helper produced the app's own key; refusing to pair them"
        }
    }
}

/// Runs a child process and returns its standard output.
public protocol CommandRunning {
    func run(_ binary: URL, _ arguments: [String]) throws -> String
}

/// The real runner.
public struct ProcessCommandRunner: CommandRunning {
    public init() {}

    public func run(_ binary: URL, _ arguments: [String]) throws -> String {
        let process = Process()
        process.executableURL = binary
        process.arguments = arguments
        let output = Pipe()
        let errors = Pipe()
        process.standardOutput = output
        process.standardError = errors
        try process.run()
        let data = output.fileHandleForReading.readDataToEndOfFile()
        let errorData = errors.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            let message = String(decoding: errorData, as: UTF8.self)
            throw PrivilegedError.badHelperKeyOutput(message)
        }
        return String(decoding: data, as: UTF8.self)
    }
}
