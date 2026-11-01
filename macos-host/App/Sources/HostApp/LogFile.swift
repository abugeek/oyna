import Foundation
import OynaHostKit

/// Redirects the process's stdout into a rotating log file.
///
/// A menu-bar app started by `launchd` at login has no terminal, so anything
/// the host prints -- capture failures, TLS rejections, pairing decisions --
/// would be lost exactly when it matters. The kit already writes one flushed
/// line per event, so pointing stdout at a file is enough to make the headless
/// case debuggable without threading a logger through every call site.
enum LogFile {
    static func redirect() {
        let base = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library")
        let directory = base.appendingPathComponent("Logs/Oyna Host", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                    attributes: [.posixPermissions: 0o700])
        } catch {
            return
        }

        let file = directory.appendingPathComponent("host.log")
        // Cap the file so a long-running host cannot fill the disk: one
        // previous generation is kept, which is enough to post-mortem a crash.
        if let size = try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? Int,
           size > 5_242_880 {
            let previous = directory.appendingPathComponent("host.log.1")
            try? FileManager.default.removeItem(at: previous)
            try? FileManager.default.moveItem(at: file, to: previous)
        }

        guard freopen(file.path, "a", stdout) != nil else { return }
        // Plan 14 C: a log is private. 0600 in a 0700 folder means another
        // local account cannot read what this Mac was showing.
        try? FileManager.default.setAttributes([.posixPermissions: 0o600],
                                               ofItemAtPath: file.path)
        setvbuf(stdout, nil, _IOLBF, 0)
        print("")
        print("--- Oyna Host \(hostVersion) started \(Date()) ---")
    }
}
