import AppKit
import OrchardStreamCore

enum HostClipboard {
    /// Called from a client session's socket thread, including from the
    /// control-event path, so it must hop to the main queue itself.
    /// `DispatchQueue.main.sync` would deadlock if a caller were ever on the
    /// main thread already; `MainThread.run` runs inline there instead
    /// (SWIFT-02).
    static func read() -> String {
        MainThread.run { NSPasteboard.general.string(forType: .string) ?? "" }
    }

    static func write(_ text: String) {
        MainThread.run {
            NSPasteboard.general.clearContents()
            if !NSPasteboard.general.setString(text, forType: .string) { log("clipboard write failed") }
        }
    }
}
