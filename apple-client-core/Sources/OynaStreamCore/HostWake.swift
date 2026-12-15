import Foundation

/// The `wake` object a host puts in its capabilities: the network cards a
/// sleeping machine can be woken through.
public enum HostWake {
    /// At most this many interfaces are kept from one host.
    public static let maxInterfaces = 16

    /// Reads version 1 wake details out of a capabilities payload. Anything
    /// malformed gives an empty list rather than an error, because wake
    /// details are a convenience and must never end a session.
    public static func interfaces(fromCapabilities payload: Data) -> [WakeInterface] {
        guard let root = try? JSONSerialization.jsonObject(with: payload) as? [String: Any],
              let wake = root["wake"] as? [String: Any],
              (wake["version"] as? Int) == 1,
              let list = wake["interfaces"] as? [Any]
        else { return [] }
        var result: [WakeInterface] = []
        for item in list.prefix(maxInterfaces) {
            guard let entry = item as? [String: Any],
                  let mac = entry["mac"] as? String, !mac.isEmpty, mac.count <= 64,
                  let broadcast = entry["broadcast"] as? String, !broadcast.isEmpty, broadcast.count <= 64
            else { continue }
            result.append(WakeInterface(mac: mac, broadcast: broadcast))
        }
        return result
    }
}

public extension CoreDevice {
    /// Remembers how to wake `peerKey`'s machine; false when it is not a paired device.
    @discardableResult
    func storeWake(peerKey: Data, interfaces: [WakeInterface]) -> Bool {
        guard !interfaces.isEmpty else { return false }
        return (try? core.storeWake(publicKey: peerKey, interfaces: interfaces)) ?? false
    }

    /// Sends the magic packet to a paired device. Returns how many packets went out.
    func wake(publicKey: Data) throws -> UInt32 {
        try core.wakeDevice(publicKey: publicKey)
    }
}
