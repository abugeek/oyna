import CryptoKit
import Foundation

/// One name for a device on every Apple app: the core's device id, which is
/// the first 16 bytes of SHA-256 over the device's public key, written as
/// lowercase hex. The Mac used to know devices by their advertised name and
/// the iPhone by a local UUID; both now also carry this id, so one app can
/// tell another which device it means.
public enum DeviceID {
    public static let byteCount = 16

    public static func of(publicKey: Data) -> String {
        SHA256.hash(data: publicKey).prefix(byteCount).map { String(format: "%02x", $0) }.joined()
    }

    public static func of(deviceIdBytes: Data) -> String? {
        guard deviceIdBytes.count == byteCount else { return nil }
        return deviceIdBytes.map { String(format: "%02x", $0) }.joined()
    }

    /// True for a 32-character lowercase hex string.
    public static func isValid(_ id: String) -> Bool {
        id.count == byteCount * 2 && id.allSatisfy { $0.isHexDigit && !$0.isUppercase }
    }
}

/// Handoff between Oyna on a Mac and on an iPhone or iPad: "you are looking at
/// this device here, keep looking at it there". The activity carries only the
/// device id and a display name; the receiving app opens the device only when
/// it already trusts it, through its own pairing, never through anything the
/// activity says.
public enum DeviceHandoff {
    public static let activityType = "oyna.abugeek.open-device"
    static let deviceKey = "device"
    static let nameKey = "name"
    static let maxNameLength = 128

    public static func userInfo(deviceID: String, name: String) -> [String: String] {
        [deviceKey: deviceID, nameKey: String(name.prefix(maxNameLength))]
    }

    /// The device id and name out of a received activity, or nil when it is not
    /// an Oyna activity or its id is malformed.
    public static func read(type: String, userInfo: [AnyHashable: Any]?) -> (deviceID: String, name: String)? {
        guard type == activityType,
              let id = userInfo?[deviceKey] as? String, DeviceID.isValid(id)
        else { return nil }
        let name = (userInfo?[nameKey] as? String).map { String($0.prefix(maxNameLength)) } ?? ""
        return (id, name)
    }
}
