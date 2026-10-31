import Foundation

/// A small on-device log for rig runs. Enabled by `--diagnostics`; the file is
/// in the app's Documents folder and can be pulled with `devicectl`.
enum DebugLog {
    private static let enabled = ProcessInfo.processInfo.arguments.contains("--diagnostics")
    private static let lock = NSLock()

    static func write(_ message: String) {
        guard enabled else { return }
        let line = "\(Date().timeIntervalSince1970) \(message)\n"
        lock.lock()
        defer { lock.unlock() }
        let url = URL.documentsDirectory.appending(path: "oyna-debug.log")
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: Data(line.utf8))
        } else {
            try? line.write(to: url, atomically: true, encoding: .utf8)
        }
    }
}
