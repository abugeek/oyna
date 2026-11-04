import Foundation

/// The privileged daemon's narrow XPC surface (plan 02 M2).
///
/// Everything the daemon may do is one of these calls. The daemon itself is
/// `oyna-privileged` inside the app bundle, registered with
/// `SMAppService.daemon`; it validates its caller (see `CallerCheck`) before it
/// exports this interface.
///
/// Requests and replies travel as property lists rather than as many typed
/// methods so one test can pin the whole wire shape. The daemon decodes a
/// `PrivilegedRequest`, validates it, and answers exactly one
/// `PrivilegedReply`.
@objc(OynaPrivilegedService)
public protocol OynaPrivilegedService {
    /// One encoded `PrivilegedRequest`; replies with an encoded
    /// `PrivilegedReply`. A nil reply data means the request could not be
    /// decoded; `error` says why.
    func perform(request: Data, reply: @escaping (Data?, String?) -> Void)
}

/// The name launchd and `NSXPCConnection` both use.
public let privilegedServiceName = "oyna.abugeek.macos.privileged"

/// What the app can ask the daemon to do.
public enum PrivilegedRequest: Codable, Equatable {
    /// Install the login-window agent and create the helper identity.
    ///
    /// `hostPublicKey` is 32 bytes of the user-session app's Ed25519 key;
    /// `advertisingKey` is the Mac's 32-byte advertising key, copied so both
    /// advertisements resolve to the same Mac (plan 02/14). The daemon chooses
    /// the helper binary itself (its sibling `oyna-host`), so a request can
    /// never become an arbitrary launchd job.
    case installLoginWindow(hostPublicKey: Data, advertisingKey: Data)
    /// Remove the agent. `forgetIdentity` also deletes the helper's key, which
    /// forces a new pairing.
    case removeLoginWindow(forgetIdentity: Bool)
    /// Turn "Wake for network access" (`pmset -a womp`) on or off. Plan 17 WK3:
    /// only ever after an explicit click, never silently.
    case setWakeForNetwork(enabled: Bool)
    /// Ask whether the daemon is reachable and what it built.
    case ping

    private enum CodingKeys: String, CodingKey {
        case kind
        case hostPublicKey
        case advertisingKey
        case forgetIdentity
        case wakeEnabled
    }

    private enum Kind: String, Codable {
        case installLoginWindow
        case removeLoginWindow
        case setWakeForNetwork
        case ping
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .installLoginWindow:
            self = .installLoginWindow(
                hostPublicKey: try container.decode(Data.self, forKey: .hostPublicKey),
                advertisingKey: try container.decode(Data.self, forKey: .advertisingKey)
            )
        case .removeLoginWindow:
            self = .removeLoginWindow(
                forgetIdentity: try container.decode(Bool.self, forKey: .forgetIdentity)
            )
        case .setWakeForNetwork:
            self = .setWakeForNetwork(
                enabled: try container.decode(Bool.self, forKey: .wakeEnabled)
            )
        case .ping:
            self = .ping
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .installLoginWindow(let key, let advertising):
            try container.encode(Kind.installLoginWindow, forKey: .kind)
            try container.encode(key, forKey: .hostPublicKey)
            try container.encode(advertising, forKey: .advertisingKey)
        case .removeLoginWindow(let forget):
            try container.encode(Kind.removeLoginWindow, forKey: .kind)
            try container.encode(forget, forKey: .forgetIdentity)
        case .setWakeForNetwork(let enabled):
            try container.encode(Kind.setWakeForNetwork, forKey: .kind)
            try container.encode(enabled, forKey: .wakeEnabled)
        case .ping:
            try container.encode(Kind.ping, forKey: .kind)
        }
    }

    /// Encodes for the wire.
    public func encoded() throws -> Data {
        let encoder = PropertyListEncoder()
        encoder.outputFormat = .binary
        return try encoder.encode(self)
    }

    /// Decodes a wire request.
    public static func decoded(from data: Data) throws -> PrivilegedRequest {
        try PropertyListDecoder().decode(PrivilegedRequest.self, from: data)
    }
}

/// The daemon's answer.
public enum PrivilegedReply: Codable, Equatable {
    /// The agent is installed. `helperPublicKey` is the helper's 32-byte key
    /// (the app adds it as a locally trusted sibling) and `plistPath` is where
    /// launchd reads the job.
    case installed(helperPublicKey: Data, plistPath: String)
    case removed
    /// The setting now has this value.
    case wakeForNetwork(enabled: Bool)
    case pong(version: String)
    case failed(message: String)

    private enum CodingKeys: String, CodingKey {
        case kind
        case helperPublicKey
        case plistPath
        case version
        case message
        case wakeEnabled
    }

    private enum Kind: String, Codable {
        case installed
        case removed
        case wakeForNetwork
        case pong
        case failed
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .installed:
            self = .installed(
                helperPublicKey: try container.decode(Data.self, forKey: .helperPublicKey),
                plistPath: try container.decode(String.self, forKey: .plistPath)
            )
        case .removed:
            self = .removed
        case .wakeForNetwork:
            self = .wakeForNetwork(
                enabled: try container.decode(Bool.self, forKey: .wakeEnabled)
            )
        case .pong:
            self = .pong(version: try container.decode(String.self, forKey: .version))
        case .failed:
            self = .failed(message: try container.decode(String.self, forKey: .message))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .installed(let key, let path):
            try container.encode(Kind.installed, forKey: .kind)
            try container.encode(key, forKey: .helperPublicKey)
            try container.encode(path, forKey: .plistPath)
        case .removed:
            try container.encode(Kind.removed, forKey: .kind)
        case .wakeForNetwork(let enabled):
            try container.encode(Kind.wakeForNetwork, forKey: .kind)
            try container.encode(enabled, forKey: .wakeEnabled)
        case .pong(let version):
            try container.encode(Kind.pong, forKey: .kind)
            try container.encode(version, forKey: .version)
        case .failed(let message):
            try container.encode(Kind.failed, forKey: .kind)
            try container.encode(message, forKey: .message)
        }
    }

    public func encoded() throws -> Data {
        let encoder = PropertyListEncoder()
        encoder.outputFormat = .binary
        return try encoder.encode(self)
    }

    public static func decoded(from data: Data) throws -> PrivilegedReply {
        try PropertyListDecoder().decode(PrivilegedReply.self, from: data)
    }
}
