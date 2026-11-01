import Foundation

// A rig-only client for the privileged daemon (plan 02 M2). It duplicates the
// wire types deliberately: it has to be a separate signed process to prove the
// caller check, and linking the kit would drag in the Rust archives.
//
//   swiftc -O scripts/rig/privileged-client.swift -o /tmp/oyna-privileged-client
//   codesign --force --sign "<Apple Development identity>" \
//     --identifier dev.oyna.hostapp /tmp/oyna-privileged-client
//   /tmp/oyna-privileged-client "/Applications/Oyna Host.app/Contents/MacOS/Oyna Host"

enum Kind: String, Codable { case installLoginWindow, removeLoginWindow, setWakeForNetwork, ping }

struct Request: Codable {
    var kind: Kind
    var hostPublicKey: Data?
    var advertisingKey: Data?
    var forgetIdentity: Bool?
    var wakeEnabled: Bool?

    static func install(_ key: Data, advertising: Data) -> Request {
        Request(kind: .installLoginWindow, hostPublicKey: key, advertisingKey: advertising, forgetIdentity: nil)
    }
    static func remove(_ forget: Bool) -> Request {
        Request(kind: .removeLoginWindow, hostPublicKey: nil, advertisingKey: nil, forgetIdentity: forget)
    }
    static func wake(_ enabled: Bool) -> Request {
        Request(kind: .setWakeForNetwork, hostPublicKey: nil, advertisingKey: nil, forgetIdentity: nil, wakeEnabled: enabled)
    }
    static let ping = Request(kind: .ping, hostPublicKey: nil, advertisingKey: nil, forgetIdentity: nil, wakeEnabled: nil)
}

enum Reply: Codable {
    case installed(helperPublicKey: Data, plistPath: String)
    case removed
    case wakeForNetwork(enabled: Bool)
    case pong(version: String)
    case failed(message: String)

    private enum CodingKeys: String, CodingKey { case kind, helperPublicKey, plistPath, version, message, wakeEnabled }
    private enum Kind: String, Codable { case installed, removed, wakeForNetwork, pong, failed }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .installed:
            self = .installed(
                helperPublicKey: try container.decode(Data.self, forKey: .helperPublicKey),
                plistPath: try container.decode(String.self, forKey: .plistPath)
            )
        case .removed: self = .removed
        case .wakeForNetwork:
            self = .wakeForNetwork(enabled: try container.decode(Bool.self, forKey: .wakeEnabled))
        case .pong: self = .pong(version: try container.decode(String.self, forKey: .version))
        case .failed: self = .failed(message: try container.decode(String.self, forKey: .message))
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .installed(let key, let path):
            try container.encode(Kind.installed, forKey: .kind)
            try container.encode(key, forKey: .helperPublicKey)
            try container.encode(path, forKey: .plistPath)
        case .removed: try container.encode(Kind.removed, forKey: .kind)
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
}

@objc protocol Service {
    func perform(request: Data, reply: @escaping (Data?, String?) -> Void)
}

let encoder = PropertyListEncoder()
encoder.outputFormat = .binary
let decoder = PropertyListDecoder()

func describe(_ reply: Reply) -> String {
    switch reply {
    case .installed(let key, let path):
        return "installed helper \(key.map { String(format: "%02x", $0) }.prefix(16))… at \(path)"
    case .removed: return "removed"
    case .wakeForNetwork(let enabled): return "wake for network access is \(enabled ? "on" : "off")"
    case .pong(let version): return "pong version \(version)"
    case .failed(let message): return "FAILED \(message)"
    }
}

func call(_ request: Request, _ name: String) {
    let connection = NSXPCConnection(machServiceName: "dev.oyna.hostapp.privileged", options: .privileged)
    connection.remoteObjectInterface = NSXPCInterface(with: Service.self)
    let semaphore = DispatchSemaphore(value: 0)
    var result = "no reply"
    let proxy = connection.remoteObjectProxyWithErrorHandler { error in
        result = "xpc error: \(error.localizedDescription)"
        semaphore.signal()
    } as? Service
    guard let proxy else {
        print("\(name): no proxy")
        return
    }
    proxy.perform(request: try! encoder.encode(request)) { data, error in
        if let error {
            result = "daemon error: \(error)"
        } else if let data, let reply = try? decoder.decode(Reply.self, from: data) {
            result = describe(reply)
        } else {
            result = "undecodable reply"
        }
        semaphore.signal()
    }
    connection.activate()
    _ = semaphore.wait(timeout: .now() + 30)
    connection.invalidate()
    print("\(name): \(result)")
}

let mode = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "cycle"
switch mode {
case "install":
    call(.install(Data(repeating: 0x11, count: 32), advertising: Data(repeating: 0x33, count: 32)), "install")
case "remove":
    call(.remove(true), "remove")
case "wake-off":
    call(.wake(false), "wake-off")
case "wake-on":
    call(.wake(true), "wake-on")
default:
    call(.ping, "ping")
    call(.install(Data(repeating: 0x11, count: 32), advertising: Data(repeating: 0x33, count: 32)), "install")
    call(.remove(true), "remove")
    call(.install(Data(repeating: 0x12, count: 32), advertising: Data(repeating: 0x33, count: 32)), "install2")
    call(.remove(false), "remove2")
    call(.ping, "ping2")
}
