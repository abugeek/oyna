import Foundation
import OynaStreamCore

/// Advertises the OynaStream listener over Bonjour so the person's other
/// devices can list nearby hosts instead of requiring a typed IP address.
///
/// Plan 14 section A: the advertisement is anonymous. A stranger sees the
/// neutral label ("Mac · 7F2K"), today's `rid`, the role, the state and the
/// protocol version; never the owner's machine name, a permanent uuid, the OS
/// tag, the codecs, the frame rate or the capability list. The label and `rid`
/// come from the sealed advertising key the core keeps beside the identity.
///
/// The identity is normally opened inside `StreamServer.run()`, which happens
/// after this advertiser starts. To keep the label ready without blocking
/// startup, `start()` opens a second short-lived `CoreDevice` on the same
/// directory: the identity and advertising key are sealed files that are only
/// read, exactly what `TrustedDevices` already does. If that fails (for
/// example the Keychain is locked) the host advertises the platform word alone
/// and says so in the log; it never falls back to the machine's name.
public final class HostAdvertiser: NSObject, NetServiceDelegate {
    private let port: UInt16
    /// `host` for the user-session host, `loginwindow` for the plan 02 helper.
    private let role: String
    /// The directory holding the sealed identity and advertising key.
    private let deviceDirectory: URL?
    /// "Mac" on this host; the only platform word a stranger ever sees.
    private let platformWord: String
    /// Seal/open the identity with the file key store. The login-window helper
    /// and any `--file-keystore` host have no user Keychain; without this the
    /// advertiser's short-lived `CoreDevice` would block on a Keychain call.
    private let forceFileKeyStore: Bool
    private var service: NetService?
    private var thread: Thread?

    public init(
        port: UInt16,
        role: String = "host",
        deviceDirectory: URL? = nil,
        platformWord: String = "Mac",
        forceFileKeyStore: Bool = false
    ) {
        self.port = port
        self.role = role
        self.deviceDirectory = deviceDirectory
        self.platformWord = platformWord
        self.forceFileKeyStore = forceFileKeyStore
    }

    public func start() {
        let (label, rid) = advertisement()
        let thread = Thread { [weak self] in
            guard let self else { return }
            let service = NetService(
                domain: "local.",
                type: "_oyna._tcp.",
                name: label,
                port: Int32(self.port)
            )
            service.delegate = self

            var txt: [String: Data] = [:]
            txt["name"] = Data(label.utf8)
            if let rid {
                txt["rid"] = Data(rid.utf8)
            }
            txt["role"] = Data(self.role.utf8)
            txt["state"] = Data("ready".utf8)
            txt["ver"] = Data("1".utf8)
            service.setTXTRecord(NetService.data(fromTXTRecord: txt))

            service.schedule(in: .current, forMode: .default)
            service.publish()
            self.service = service
            RunLoop.current.run()
        }
        thread.name = "oyna.bonjour"
        thread.start()
        self.thread = thread
        log("advertising \"\(label)\" on _oyna._tcp port \(port)")
    }

    /// The neutral label and today's rid, read from the sealed advertising key.
    private func advertisement() -> (label: String, rid: String?) {
        guard let directory = deviceDirectory else {
            return (platformWord, nil)
        }
        do {
            let device = try CoreDevice(
                dataDir: directory,
                forceFileKeyStore: forceFileKeyStore
            )
            let code = try device.core.advertisingCode(platformWord: platformWord)
            let rid = code.rid.map { String(format: "%02x", $0) }.joined()
            let deviceName = device.deviceName().trimmingCharacters(in: .whitespacesAndNewlines)
            return (deviceName.isEmpty ? code.label : deviceName, rid)
        } catch {
            // No identity yet, or the Keychain is locked. A neutral label is
            // still safe; a machine name would not be.
            log("advertising: no advertising key yet (\(error)); using \"\(platformWord)\"")
            return (platformWord, nil)
        }
    }

    public func stop() {
        service?.stop()
        service = nil
    }

    public func netServiceDidPublish(_ sender: NetService) {
        log("bonjour: published \(sender.name)")
    }

    public func netService(_ sender: NetService, didNotPublish errorDict: [String: NSNumber]) {
        log("bonjour: publish failed \(errorDict)")
    }

    public func netServiceDidStop(_ sender: NetService) {
        log("bonjour: stopped \(sender.name)")
    }
}
