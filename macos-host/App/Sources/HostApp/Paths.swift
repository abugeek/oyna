import Foundation
import SystemConfiguration

/// The names this app writes on disk.
///
/// The bundle identifier and the Application Support folder stay
/// `dev.oyna.hostapp`: changing them would drop the Screen Recording and
/// Accessibility grants and the Keychain item's ACL, which means a permission
/// prompt for every person on every update. Only the name a person sees is
/// "Oyna".
enum OynaPaths {
    static var libraryDirectory: URL {
        FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library")
    }

    /// `~/Library/Logs/Oyna`, with the old `Oyna Host` folder merged once.
    static var logDirectory: URL {
        let current = libraryDirectory.appendingPathComponent("Logs/Oyna", isDirectory: true)
        migrateLegacyLogs(to: current)
        return current
    }

    /// Moves the logs of the pre-rename app into `current`, then removes the
    /// old folder. Files already in `current` win, so a restart in the middle
    /// of the move cannot lose the new log.
    private static func migrateLegacyLogs(to current: URL) {
        let fm = FileManager.default
        let legacy = libraryDirectory.appendingPathComponent("Logs/Oyna Host", isDirectory: true)
        guard fm.fileExists(atPath: legacy.path) else { return }
        try? fm.createDirectory(at: current, withIntermediateDirectories: true)
        if let items = try? fm.contentsOfDirectory(at: legacy, includingPropertiesForKeys: nil) {
            for item in items {
                let destination = current.appendingPathComponent(item.lastPathComponent)
                if !fm.fileExists(atPath: destination.path) {
                    try? fm.moveItem(at: item, to: destination)
                } else {
                    try? fm.removeItem(at: item)
                }
            }
        }
        try? fm.removeItem(at: legacy)
    }
}


/// The name other devices see for this Mac: what the person calls it in System
/// Settings → General → About ("Abdullah's Mac mini"). Used as the friendly
/// guess until the person chooses a name in onboarding or Settings.
enum DeviceName {
    static var thisMac: String {
        if let raw = SCDynamicStoreCopyComputerName(nil, nil) as String? {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty { return trimmed }
        }
        if let localized = Host.current().localizedName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !localized.isEmpty {
            return localized
        }
        let host = ProcessInfo.processInfo.hostName.trimmingCharacters(in: .whitespacesAndNewlines)
        return host.isEmpty ? "Mac" : host
    }
}
