import AppKit
import SwiftUI

/// Hosts the pairing and trusted-device windows. Two tiny controllers instead
/// of one generic helper because each window exists at most once and must come
/// back to the front on a second request.
@MainActor
final class PairingWindowController {
    static let shared = PairingWindowController()
    private var window: NSWindow?

    func show(expiresAt: Date) {
        window?.close()
        let view = PairingWindow(expiresAt: expiresAt)
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = "Pair a device"
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// Closes the window because the offer is no longer live (answered, or
    /// expired). Safe to call when nothing is showing.
    func close() {
        window?.close()
        window = nil
    }
}

@MainActor
final class TrustedDevicesWindowController {
    static let shared = TrustedDevicesWindowController()
    private var window: NSWindow?

    func show(directory: URL) {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let view = TrustedDevicesView(directory: directory)
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = "Trusted devices"
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
