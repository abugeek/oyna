import Foundation
import OynaStreamCore

/// One `_oyna._tcp` advertisement, as a list row.
///
/// A stranger's record carries only `rid`, `role`, `state` and `ver`, so the
/// row shows the neutral label the host advertises. A device this app trusts
/// resolves `rid` (today's or yesterday's) to the real name and key.
struct DiscoveredHost: Identifiable, Equatable, Sendable {
    let id: String
    /// The service instance name, e.g. "Mac · 7F2K".
    let name: String
    let serviceName: String
    let domain: String
    let advertisement: HostAdvertisement
    /// The paired device behind `rid`, when this app already knows the host.
    let resolvedName: String?
    let resolvedKey: Data?
    let resolvedKind: DeviceKind?

    /// What the row calls this host.
    var displayName: String {
        resolvedName ?? name
    }

    /// Whether the host is one of this app's paired devices.
    var paired: Bool {
        resolvedKey != nil
    }

    /// The second line: tier and state, never a guess about the owner.
    var detail: String {
        if advertisement.needsPermission {
            return String(localized: "Needs a permission on the Mac")
        }
        if paired {
            if advertisement.isLoginWindow { return String(localized: "At the login window") }
            return resolvedKind == .personal ? String(localized: "My Devices") : String(localized: "Saved")
        }
        return advertisement.isLoginWindow ? String(localized: "At the login window") : String(localized: "Found nearby")
    }

    /// Maps matching hosts together: the login-window helper and the
    /// user-session host of one Mac resolve to the same device key.
    var groupingKey: String {
        if let resolvedKey {
            return resolvedKey.base64EncodedString()
        }
        return advertisement.rid?.base64EncodedString() ?? id
    }

    /// The device store used only to resolve `rid`s. `try?` and not `.shared`:
    /// a store that cannot open (a simulator build without a Keychain
    /// entitlement, for instance) must leave every row neutral, never crash
    /// the list.
    private nonisolated(unsafe) static let device: CoreDevice? = try? CoreDevice()

    static var ownRid: Data? { device?.advertisingCode(platformWord: "iPhone")?.rid }

    static func resolve(_ advertisement: HostAdvertisement) -> (name: String?, key: Data?, kind: DeviceKind?) {
        guard let rid = advertisement.rid,
              let device,
              let resolved = device.resolveAdvertisingRid(rid)
        else {
            return (nil, nil, nil)
        }
        return (resolved.displayName, resolved.publicKey, resolved.kind)
    }
}
