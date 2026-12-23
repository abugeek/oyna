import LocalAuthentication
import OynaStreamCore
import SwiftUI

/// Everything this app keeps on the device: what it is, and how to erase it.
/// Built from the paths the app writes, so a new file has to be added here.
enum StoredData {
    struct Item: Identifiable {
        let id: String
        let name: LocalizedStringKey
        let detail: LocalizedStringKey
        let bytes: Int
    }

    private static var identity: URL { CoreDevice.defaultDirectory() }
    static let shareLog = URL.documentsDirectory.appending(path: "screen-share.log")
    private static var logs: [URL] {
        ["oyna-debug.log", "stream-metrics.json", "stream-error.txt"].map { URL.documentsDirectory.appending(path: $0) }
            + [shareLog]
    }
    private static let domain = Bundle.main.bundleIdentifier ?? "oyna.abugeek.ios"

    static func items() -> [Item] {
        let settings = UserDefaults.standard.persistentDomain(forName: domain) ?? [:]
        let plist = (try? PropertyListSerialization.data(fromPropertyList: settings, format: .binary, options: 0))?.count ?? 0
        return [
            Item(id: "identity", name: "This device's name and keys",
                 detail: "How your other devices recognise this one.",
                 bytes: size(identity) - size(identity.appending(path: "trust.sealed"))),
            Item(id: "devices", name: "My Devices and Saved",
                 detail: "The devices you added and what each may use.",
                 bytes: size(identity.appending(path: "trust.sealed"))),
            Item(id: "settings", name: "Settings",
                 detail: "Your choices, gamepad layout, and the addresses of devices you opened.", bytes: plist),
            Item(id: "logs", name: "Connection log",
                 detail: "Technical details of recent connections, to find problems.",
                 bytes: logs.reduce(0) { $0 + size($1) }),
        ].filter { $0.bytes > 0 }
    }

    private static func size(_ url: URL) -> Int {
        let manager = FileManager.default
        var isFolder: ObjCBool = false
        guard manager.fileExists(atPath: url.path, isDirectory: &isFolder) else { return 0 }
        let files = isFolder.boolValue
            ? (manager.enumerator(at: url, includingPropertiesForKeys: nil)?.allObjects as? [URL] ?? []) : [url]
        return files.reduce(0) { $0 + ((try? $1.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0) }
    }

    /// The device's own unlock, so a borrowed phone can't be wiped. A device
    /// with no passcode has nobody to check for; the question before is all.
    static func unlock() async -> Bool {
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else { return true }
        return (try? await context.evaluatePolicy(
            .deviceOwnerAuthentication,
            localizedReason: String(localized: "Erase this device's Oyna name, keys and devices."))) ?? false
    }

    /// Erases all of it. The keys go first: if a later step fails, this device
    /// is already unknown to the others and only leftovers remain.
    @MainActor static func erase() throws {
        ScreenShare.shared.stop()
        for service in ["oyna.abugeek.device", "oyna.abugeek.mobile.pairing"] {
            let status = SecItemDelete([kSecClass as String: kSecClassGenericPassword,
                                        kSecAttrService as String: service] as CFDictionary)
            guard status == errSecSuccess || status == errSecItemNotFound else {
                throw ClientError.message("Keychain \(status)")
            }
        }
        for url in [identity] + logs where FileManager.default.fileExists(atPath: url.path) {
            try FileManager.default.removeItem(at: url)
        }
        SessionActivityController.publish([])
        SharedDevices.defaults?.removePersistentDomain(forName: SharedDevices.appGroup)
        UserDefaults.standard.removePersistentDomain(forName: domain)
    }
}

struct StoredDataView: View {
    @State private var items: [StoredData.Item] = []

    var body: some View {
        List {
            Section {
                ForEach(items) { item in
                    VStack(alignment: .leading, spacing: 4) {
                        LabeledContent {
                            Text(Int64(item.bytes), format: .byteCount(style: .file))
                        } label: {
                            Text(item.name)
                        }
                        Text(item.detail).font(.footnote).foregroundStyle(.secondary)
                    }
                }
            } footer: {
                Text("Nothing here leaves this device unless you send it.")
            }
        }
        .navigationTitle("What Oyna stores")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { items = StoredData.items() }
    }
}

/// Shown instead of the app once everything is erased. The open app still holds
/// the old keys in memory, so it has to be opened again before it can be used.
struct ForgottenView: View {
    var body: some View {
        ContentUnavailableView {
            Label { Text("Everything forgotten") } icon: { OynaMarkView(size: 64) }
        } description: {
            Text("Close Oyna and open it again to set it up from the beginning.")
        }
        .accessibilityIdentifier("everythingForgotten")
    }
}
