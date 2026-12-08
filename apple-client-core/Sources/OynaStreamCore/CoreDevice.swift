import CryptoKit
import Foundation
import LocalAuthentication
import Security
#if os(iOS)
import UIKit
#elseif os(macOS)
import SystemConfiguration
#endif

/// Why the shared core could not be opened or asked to do something.
public enum CoreDeviceError: Error, LocalizedError {
    case keyStore(String)
    case core(String)
    case tls(String)
    case pairing(String)
    case closed

    public var errorDescription: String? {
        switch self {
        case .keyStore(let detail): return "key store: \(detail)"
        case .core(let detail): return "core: \(detail)"
        case .tls(let detail): return "TLS: \(detail)"
        case .pairing(let detail): return "pairing: \(detail)"
        case .closed: return "the connection closed"
        }
    }
}

/// The core's wrapping key in the macOS/iOS Keychain.
///
/// The core generates the Ed25519 identity; the Keychain holds the AES-256-GCM
/// key that seals it. The raw identity key exists only in the core's memory
/// while running.
public final class KeychainKeyStore: PlatformKeyStore, @unchecked Sendable {
    private let service = "oyna.abugeek.device"
    private let account = "wrap-v1"

    public init() {}

    public func seal(plaintext: Data) throws -> Data {
        let sealed = try AES.GCM.seal(plaintext, using: try wrappingKey())
        guard let combined = sealed.combined else {
            throw KeyStoreFailure.Unavailable(detail: "AES-GCM produced no combined box")
        }
        return combined
    }

    public func unseal(sealed: Data) throws -> Data {
        do {
            let box = try AES.GCM.SealedBox(combined: sealed)
            return try AES.GCM.open(box, using: try wrappingKey())
        } catch {
            throw KeyStoreFailure.Rejected
        }
    }

    public func authenticate(reason: String) throws {
        #if targetEnvironment(simulator)
        // The simulator has no enrolled passcode, and its LocalAuthentication
        // prompt cannot be answered by a UI test or by the person looking at
        // the Simulator window. Without this, pairing blocks for two minutes
        // at `TrustStore::add_paired` and then fails. The Keychain item and the
        // core identity are still bound to this simulator.
        return
        #endif
        let context = LAContext()
        context.localizedCancelTitle = "Do Not Add"
        var error: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &error) else {
            // Headless hosts and SSH sessions have no unlock UI. The Keychain
            // item (or the file fallback) is still bound to this device.
            FileHandle.standardError.write(
                Data("[device] no device unlock available (\(error?.localizedDescription ?? "unknown")); continuing\n".utf8))
            return
        }
        let semaphore = DispatchSemaphore(value: 0)
        var allowed = false
        context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { success, _ in
            allowed = success
            semaphore.signal()
        }
        if semaphore.wait(timeout: .now() + 120) == .timedOut {
            throw KeyStoreFailure.Denied
        }
        if !allowed {
            throw KeyStoreFailure.Denied
        }
    }

    private func wrappingKey() throws -> SymmetricKey {
        if let existing = readKey() {
            return SymmetricKey(data: existing)
        }
        var bytes = Data(count: 32)
        let status = bytes.withUnsafeMutableBytes { buffer in
            SecRandomCopyBytes(kSecRandomDefault, 32, buffer.baseAddress!)
        }
        guard status == errSecSuccess else {
            throw KeyStoreFailure.Unavailable(detail: "SecRandomCopyBytes failed: \(status)")
        }
        let add: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: bytes,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let added = SecItemAdd(add as CFDictionary, nil)
        guard added == errSecSuccess else {
            throw KeyStoreFailure.Unavailable(detail: "Keychain add failed: \(added)")
        }
        return SymmetricKey(data: bytes)
    }

    private func readKey() -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess else {
            return nil
        }
        return item as? Data
    }
}

/// A file-backed wrapping key for headless hosts where the login Keychain is
/// unavailable over SSH. The key file is mode 0600, the same protection the
/// existing long-code host uses for its PKCS#12 password.
public final class FileKeyStore: PlatformKeyStore, @unchecked Sendable {
    private let keyFile: URL
    private var cached: SymmetricKey?

    public init(directory: URL) {
        keyFile = directory.appendingPathComponent("wrapping.key")
    }

    public func seal(plaintext: Data) throws -> Data {
        let sealed = try AES.GCM.seal(plaintext, using: try key())
        guard let combined = sealed.combined else {
            throw KeyStoreFailure.Unavailable(detail: "AES-GCM produced no combined box")
        }
        return combined
    }

    public func unseal(sealed: Data) throws -> Data {
        do {
            return try AES.GCM.open(try AES.GCM.SealedBox(combined: sealed), using: try key())
        } catch {
            throw KeyStoreFailure.Rejected
        }
    }

    public func authenticate(reason: String) throws {}

    private func key() throws -> SymmetricKey {
        if let cached { return cached }
        let manager = FileManager.default
        if let data = try? Data(contentsOf: keyFile), data.count == 32 {
            let key = SymmetricKey(data: data)
            cached = key
            return key
        }
        var bytes = Data(count: 32)
        let status = bytes.withUnsafeMutableBytes { buffer in
            SecRandomCopyBytes(kSecRandomDefault, 32, buffer.baseAddress!)
        }
        guard status == errSecSuccess else {
            throw KeyStoreFailure.Unavailable(detail: "SecRandomCopyBytes failed: \(status)")
        }
        guard manager.createFile(atPath: keyFile.path, contents: bytes,
                                 attributes: [.posixPermissions: 0o600]) else {
            throw KeyStoreFailure.Unavailable(detail: "cannot write \(keyFile.path)")
        }
        let key = SymmetricKey(data: bytes)
        cached = key
        return key
    }
}

/// One core per app: identity, trust store and permissions.
public final class CoreDevice: @unchecked Sendable {
    public static let shared: CoreDevice = {
        do {
            return try CoreDevice()
        } catch {
            fatalError("Oyna device core failed to open: \(error)")
        }
    }()

    public let core: Core
    public var info: DeviceInfo { core.thisDevice() }
    private let trustSyncLock = NSLock()
    private var trustSyncStarted: Set<Data> = []

    public static func defaultDeviceName() -> String {
        #if os(iOS)
        let raw: String
        if Thread.isMainThread {
            raw = MainActor.assumeIsolated { UIDevice.current.model }
        } else {
            raw = DispatchQueue.main.sync {
                MainActor.assumeIsolated { UIDevice.current.model }
            }
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "iPhone" : String(trimmed.prefix(64))
        #elseif os(macOS)
        if let dynamicName = SCDynamicStoreCopyComputerName(nil, nil) as String? {
            let trimmed = dynamicName.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return String(trimmed.prefix(64))
            }
        }
        if let localized = Host.current().localizedName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !localized.isEmpty {
            return String(localized.prefix(64))
        }
        return String(ProcessInfo.processInfo.hostName.prefix(64))
        #else
        return String(ProcessInfo.processInfo.hostName.prefix(64))
        #endif
    }

    public init(dataDir: URL? = nil, deviceName: String? = nil, forceFileKeyStore: Bool = false) throws {
        let directory = dataDir ?? CoreDevice.defaultDirectory()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let name = deviceName ?? CoreDevice.defaultDeviceName()
        let keyStore: PlatformKeyStore
        let keychain = KeychainKeyStore()
        let keychainWorks = !forceFileKeyStore
            && ((try? keychain.seal(plaintext: Data([1, 2, 3])))
                .flatMap { (try? keychain.unseal(sealed: $0)) != nil } ?? false)
        if keychainWorks {
            keyStore = keychain
        } else {
            FileHandle.standardError.write(
                Data("[device] Keychain unavailable; sealing with \(directory.path)/wrapping.key (0600)\n".utf8))
            keyStore = FileKeyStore(directory: directory)
        }
        func open(_ store: PlatformKeyStore) throws -> Core {
            #if os(iOS)
            let localPlatform: Platform = .ios
            #else
            let localPlatform: Platform = .macOs
            #endif
            return try Core(
                keyStore: store,
                dataDir: directory.path,
                deviceName: String(name.prefix(64)),
                platform: localPlatform
            )
        }
        let opened: Core
        do {
            opened = try open(keyStore)
        } catch let first as KeyStoreFailure {
            // The keychain may be available while an older identity was
            // sealed with the file fallback (or the reverse). Try the other
            // store before giving up, instead of crashing at startup.
            guard keychainWorks else { throw CoreDeviceError.keyStore("\(first)") }
            let fallback = FileKeyStore(directory: directory)
            FileHandle.standardError.write(
                Data("[device] Keychain could not open the existing identity; using the file key\n".utf8))
            do {
                opened = try open(fallback)
            } catch let second as KeyStoreFailure {
                throw CoreDeviceError.keyStore("\(second)")
            } catch {
                throw CoreDeviceError.core("\(error)")
            }
        } catch CoreError.KeyStore(let message) {
            // The store opened but could not unseal this file: the identity
            // was sealed with the other store (the login-window helper's
            // root-owned identity is file-sealed by design). Try the file
            // fallback before reporting it unusable.
            guard keychainWorks else {
                // The file store was already the primary; there is nothing
                // else to try, so report what it actually said.
                throw CoreDeviceError.keyStore(message)
            }
            let fallback = FileKeyStore(directory: directory)
            FileHandle.standardError.write(
                Data("[device] Keychain store cannot unseal the identity; using the file key\n".utf8))
            do {
                opened = try open(fallback)
            } catch {
                throw CoreDeviceError.core("\(error)")
            }
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
        core = opened
    }

    public static func defaultDirectory() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("Oyna/device", isDirectory: true)
    }

    /// Starts the viewer side. The first outgoing bytes are the ClientHello.
    public func startClient(pairing: Bool) throws -> TlsSession {
        do {
            return try core.startClientSession(pairing: pairing)
        } catch {
            throw CoreDeviceError.tls("\(error)")
        }
    }

    /// Starts a one-off request to a host outside the trusted group.
    public func startOneOff() throws -> TlsSession {
        do {
            return try core.startOneOffSession()
        } catch {
            throw CoreDeviceError.tls("\(error)")
        }
    }

    /// Starts an old pinned-code session in the core; the caller upgrades it to
    /// device identities with `OPA2`.
    public func startLegacy(code: String) throws -> TlsSession {
        do {
            return try core.startLegacySession(code: code)
        } catch {
            throw CoreDeviceError.tls("\(error)")
        }
    }

    public func legacyFingerprint(code: String) throws -> Data {
        do {
            return try core.legacyFingerprint(code: code)
        } catch {
            throw CoreDeviceError.tls("\(error)")
        }
    }

    /// Accepts a host connection from the accumulated ClientHello bytes.
    /// Returns nil until the ClientHello is complete.
    public func acceptServer(clientHello: Data) throws -> TlsSession? {
        do {
            return try core.startServerSession(clientHello: clientHello)
        } catch CoreError.Incomplete {
            return nil
        } catch {
            throw CoreDeviceError.tls("\(error)")
        }
    }

    public func device(forKey key: Data) -> TrustedDevice? {
        (try? core.trustedDevices())?.first { $0.publicKey == key }
    }

    /// Writes an advertising key into a fresh identity directory (plan 02).
    ///
    /// Used by the privileged installer so the login-window helper shares the
    /// Mac's key and both advertisements resolve to the same Mac. Calls the FFI
    /// directly: opening a `CoreDevice` first would create a random key and the
    /// import would then (correctly) refuse to replace it.
    public static func installAdvertisingKey(_ key: Data, dataDir: URL) throws {
        let store = FileKeyStore(directory: dataDir)
        try OynaStreamCore.importAdvertisingKey(
            keyStore: store,
            dataDir: dataDir.path,
            key: key
        )
    }

    /// This device's 32-byte advertising key (plan 14 A).
    ///
    /// Secret: a host sends it only inside an authenticated session (type 29
    /// `ADV_KEY`), and the installer copies it to the login-window helper. It
    /// must never be logged or put in a Bonjour record.
    public func advertisingKey() -> Data {
        core.advertisingKey()
    }

    /// Today's anonymous advertisement: the 8-byte `rid` and the neutral
    /// label such as "Mac · 7F2K". Both rotate at midnight UTC.
    public func advertisingCode(platformWord: String) -> AdvertisingCode? {
        try? core.advertisingCode(platformWord: platformWord)
    }

    /// The trusted device behind a scanned `rid`, accepting today's and
    /// yesterday's value.
    public func resolveAdvertisingRid(_ rid: Data) -> TrustedDevice? {
        try? core.resolveAdvertisingRid(rid: rid)
    }

    /// Stores the advertising key a trusted host sent over a session.
    ///
    /// Returns false when the host is not trusted; a one-off host leaves
    /// nothing behind.
    @discardableResult
    public func storeAdvertisingKey(forKey key: Data, advertisingKey: Data) -> Bool {
        (try? core.storeAdvertisingKey(publicKey: key, key: advertisingKey)) ?? false
    }

    /// Trusts a device this Mac paired locally, without a network handshake
    /// (plan 02: the user-session app and its login-window helper).
    ///
    /// Asks for the platform unlock like any pairing and refuses a revoked key.
    @discardableResult
    public func addLocalSibling(peerKey: Data, name: String) throws -> DeviceEvent {
        try core.addLocalSibling(peerKey: peerKey, name: name, platform: .macOs)
    }

    public func deviceName() -> String {
        core.deviceName()
    }

    public func setDeviceName(_ name: String) throws {
        do {
            try core.setDeviceName(name: name)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func hasChosenName() -> Bool {
        core.hasChosenName()
    }

    public func myDevices() throws -> [TrustedDevice] {
        do {
            return try core.myDevices()
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func savedDevices() throws -> [TrustedDevice] {
        do {
            return try core.savedDevices()
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func staleMyDevices() throws -> [TrustedDevice] {
        do {
            return try core.staleMyDevices()
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public var myDevicesSoftCap: Int {
        Int(core.myDevicesSoftCap())
    }

    @discardableResult
    public func promoteToMine(_ publicKey: Data) throws -> DeviceEvent {
        do {
            return try core.promoteToMine(publicKey: publicKey)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func removeSavedDevice(_ publicKey: Data) throws {
        do {
            try core.removeSavedDevice(publicKey: publicKey)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func setAskEachTime(_ publicKey: Data, ask: Bool) throws {
        do {
            try core.setAskEachTime(publicKey: publicKey, ask: ask)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func setDeviceNickname(_ publicKey: Data, nickname: String?) throws {
        do {
            try core.setDeviceNickname(publicKey: publicKey, nickname: nickname)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func setPermissions(_ publicKey: Data, permissions: Permissions) throws {
        do {
            try core.setPermissions(publicKey: publicKey, permissions: permissions)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    @discardableResult
    public func revoke(_ publicKey: Data) throws -> Data {
        do {
            return try core.revoke(publicKey: publicKey)
        } catch {
            throw CoreDeviceError.core("\(error)")
        }
    }

    public func allows(_ key: Data, view: Bool, control: Bool) -> Bool {
        let permissions = Permissions(
            view: view,
            control: control,
            clipboard: false,
            files: false
        )
        return (try? core.allows(publicKey: key, permissions: permissions)) ?? false
    }

    /// Signed introductions for `peerKey`, asked for at most once per app run.
    ///
    /// Sending records needs the person's unlock. A dropped or reconnecting
    /// stream must not re-open that prompt on every attempt, so a refusal or a
    /// prompt in flight is remembered for this process.
    public func trustRecordsOnce(peerKey: Data) -> [Data] {
        trustSyncLock.lock()
        if trustSyncStarted.contains(peerKey) {
            trustSyncLock.unlock()
            return []
        }
        trustSyncStarted.insert(peerKey)
        trustSyncLock.unlock()
        do {
            return try core.recordsFor(peerKey: peerKey)
        } catch {
            NSLog("Trusted-device introductions not sent: %@", error.localizedDescription)
            return []
        }
    }

    public func openPairingOffer() throws -> Date {
        let expiry = try core.openPairingOffer()
        return Date(timeIntervalSince1970: TimeInterval(expiry))
    }

    /// Creates a scan offer for this host with its LAN addresses.
    ///
    /// The handle owns the offer's secret, which is what the host verifies a
    /// scanning phone's proof against, so the caller keeps it for as long as the
    /// code is on screen.
    public func createScanOffer(addresses: [String], baseUrl: String?) throws -> ScanOfferHandle {
        do {
            return try core.createScanOffer(addresses: addresses, baseUrl: baseUrl)
        } catch {
            throw CoreDeviceError.pairing("\(error)")
        }
    }

    public func beginPairingInitiator(channelBinding: Data) throws -> PairingStart {
        do {
            return try core.beginPairingInitiator(channelBinding: channelBinding)
        } catch {
            throw CoreDeviceError.pairing("\(error)")
        }
    }

    public func beginPairingResponder(channelBinding: Data, commit: Data) throws -> PairingStart {
        do {
            return try core.beginPairingResponder(channelBinding: channelBinding, commit: commit)
        } catch {
            throw CoreDeviceError.pairing("\(error)")
        }
    }

    @discardableResult
    public func finishPairing(_ session: PairingHandle) throws -> PairingChoice {
        do {
            let peerPlatform = (try? session.pairedPeer())?.platform ?? .unknown
            _ = try core.finishPairing(session: session, peerPlatform: peerPlatform)
            return try session.tier()
        } catch {
            throw CoreDeviceError.pairing("\(error)")
        }
    }
}

public extension TrustedDevice {
    var displayName: String {
        if let nickname {
            let trimmed = nickname.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        return name
    }

    var isMine: Bool { kind == .personal }
    var isSaved: Bool { kind == .saved }
}
