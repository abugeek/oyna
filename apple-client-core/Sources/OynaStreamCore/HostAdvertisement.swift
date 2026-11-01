import Foundation

/// The TXT record of one `_oyna._tcp` advertisement (plan 14 PR2).
///
/// The host publishes only four keys: `rid`, `role`, `state` and `ver`. A
/// viewer cannot learn the owner's name, the OS, the codecs or any capability
/// from the record; it resolves `rid` against the devices it trusts, and learns
/// the rest after the handshake.
public struct HostAdvertisement: Equatable, Sendable {
    /// Today's (or yesterday's) anonymous id, when the record carries one.
    public var rid: Data?
    /// `host` for the user-session host, `loginwindow` for the plan 02 helper.
    public var role: String
    /// `ready`, `busy`, or `noaccess` when the Mac needs a permission.
    public var state: String
    /// Protocol version range; one value today.
    public var version: String?

    public static let loginWindowRole = "loginwindow"
    public static let noAccessState = "noaccess"

    public init(txt: [String: String]) {
        rid = txt["rid"].flatMap(Self.bytes(fromHex:))
        role = txt["role"].flatMap { $0.isEmpty ? nil : $0 } ?? "host"
        state = txt["state"].flatMap { $0.isEmpty ? nil : $0 } ?? "ready"
        version = txt["ver"]
    }

    /// Whether this advertisement is the login-window helper's.
    public var isLoginWindow: Bool {
        role == Self.loginWindowRole
    }

    /// Whether the host says it cannot capture until someone grants a
    /// permission at the Mac (the viewer explains instead of retrying).
    public var needsPermission: Bool {
        state == Self.noAccessState
    }

    /// Parses 16 hex characters. Anything else is not an id.
    public static func bytes(fromHex text: String) -> Data? {
        guard text.count == 16 else { return nil }
        var bytes = [UInt8]()
        bytes.reserveCapacity(8)
        var index = text.startIndex
        while index < text.endIndex {
            let next = text.index(index, offsetBy: 2)
            guard let byte = UInt8(text[index..<next], radix: 16) else { return nil }
            bytes.append(byte)
            index = next
        }
        return Data(bytes)
    }
}
