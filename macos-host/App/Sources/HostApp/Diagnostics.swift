import AppKit
import OynaHostKit

/// One-click diagnostics for the pilot: what the host is doing, what is
/// granted, where the logs are, and the tail of the host log. The person
/// chooses to paste it into a message; nothing is uploaded.
enum Diagnostics {
    /// `~/Library/Logs/Oyna Host`, the folder `LogFile.redirect` writes.
    static func logDirectory() -> URL {
        let base = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library")
        return base.appendingPathComponent("Logs/Oyna Host", isDirectory: true)
    }

    /// The text copied to the clipboard. Deterministic and safe to read aloud.
    static func text(
        status: String,
        port: String,
        viewers: [ViewerSession],
        paused: Bool,
        screenRecording: Bool,
        accessibility: Bool,
        loginWindow: Bool,
        startAtLogin: Bool
    ) -> String {
        let version = ProcessInfo.processInfo.operatingSystemVersion
        var lines: [String] = [
            "Oyna Host \(hostVersion)",
            "macOS \(version.majorVersion).\(version.minorVersion).\(version.patchVersion)",
            "status: \(status)",
            "port: \(port)",
            "viewers: \(viewers.count)"
                + (viewers.isEmpty ? "" : " (" + viewers.map(\.peer).joined(separator: ", ") + ")"),
            "paused: \(paused)",
            "screen recording: \(screenRecording ? "granted" : "missing")",
            "accessibility: \(accessibility ? "granted" : "missing")",
            "login window: \(loginWindow ? "installed" : "off")",
            "start at login: \(startAtLogin ? "on" : "off")",
            "logs: \(logDirectory().path) (host.log, engine.log)",
        ]

        let log = logDirectory().appendingPathComponent("host.log")
        if let handle = try? FileHandle(forReadingFrom: log) {
            defer { try? handle.close() }
            let size = (try? handle.seekToEnd()) ?? 0
            let window: UInt64 = 32_000
            try? handle.seek(toOffset: size > window ? size - window : 0)
            if let data = try? handle.readToEnd(),
               let tail = String(data: data, encoding: .utf8) {
                let recent = tail.split(separator: "\n").suffix(30).joined(separator: "\n")
                lines.append("")
                lines.append("--- host.log (last 30 lines) ---")
                lines.append(recent)
            }
        }
        return lines.joined(separator: "\n")
    }

    /// Copies the text and says so, the same way the other menu actions speak.
    @MainActor
    static func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        Announce.say("Diagnostics copied to the clipboard")
    }
}
