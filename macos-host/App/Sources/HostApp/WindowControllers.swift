import AppKit
import SwiftUI

/// Hosts the pairing window the welcome tour opens. It exists at most once and
/// comes back to the front on a second request.
@MainActor
final class PairingWindowController: NSObject, NSWindowDelegate {
    static let shared = PairingWindowController()
    private var window: NSWindow?
    private var expiresAt: Date?
    private var onClose: (() -> Void)?

    /// - Parameters:
    ///   - currentQr: the code as it is now; the offer rotates every 30 s.
    ///   - onClose: runs once when the window goes, however it goes.
    func show(expiresAt: Date, currentQr: @escaping () -> QrModules?, onClose: @escaping () -> Void) {
        close()
        let view = PairingWindow(expiresAt: expiresAt, currentQr: currentQr)
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = L("pairing_window.window_title", "Pair a device")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.center()
        self.window = window
        self.expiresAt = expiresAt
        self.onClose = onClose
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// Closes the window because the offer is no longer live (answered, or
    /// expired). Safe to call when nothing is showing.
    func close() {
        let window = self.window
        self.window = nil
        window?.close()
        finish()
    }

    /// Closes the window only if it still shows the offer that expires at
    /// `expiry`, so the timer of an older offer cannot close a newer one.
    func close(ifExpiringAt expiry: Date) {
        guard expiresAt == expiry else { return }
        close()
    }

    func windowWillClose(_ notification: Notification) {
        guard (notification.object as? NSWindow) === window else { return }
        window = nil
        finish()
    }

    private func finish() {
        expiresAt = nil
        let onClose = self.onClose
        self.onClose = nil
        onClose?()
    }
}
