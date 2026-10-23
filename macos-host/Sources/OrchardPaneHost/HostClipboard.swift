import AppKit

enum HostClipboard {
    static func read() -> String {
        DispatchQueue.main.sync { NSPasteboard.general.string(forType: .string) ?? "" }
    }

    static func write(_ text: String) {
        DispatchQueue.main.sync {
            NSPasteboard.general.clearContents()
            if !NSPasteboard.general.setString(text, forType: .string) { log("clipboard write failed") }
        }
    }
}
