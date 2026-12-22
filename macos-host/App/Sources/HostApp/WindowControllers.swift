import AppKit
import SwiftUI

/// Hosts the pairing window the welcome tour opens. It exists at most once and
/// comes back to the front on a second request.
@MainActor
final class PairingWindowController: NSObject, NSWindowDelegate {
    static let shared = PairingWindowController()
    private var window: NSWindow?
    private var expiresAt = Date.distantPast
    private var onClose: (() -> Void)?

    /// `onClose` runs once, however the window goes away.
    func show(expiresAt: Date, currentQr: @escaping () -> QrModules?, onClose: @escaping () -> Void) {
        // A second request replaces the first; its offer is the live one now.
        self.onClose = nil
        window?.close()
        self.expiresAt = expiresAt
        self.onClose = onClose
        let view = PairingWindow(expiresAt: expiresAt, currentQr: currentQr)
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = L("pairing_window.window_title", "Pair a device")
        window.delegate = self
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

    /// Closes the window when its two minutes are over, unless a newer offer
    /// has replaced it.
    func closeIfExpired() {
        if expiresAt <= Date() { close() }
    }

    func windowWillClose(_ notification: Notification) {
        let ended = onClose
        onClose = nil
        ended?()
    }
}
