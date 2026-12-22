import AppKit
import SwiftUI

/// Hosts the pairing and trusted-device windows. Two tiny controllers instead
/// of one generic helper because each window exists at most once and must come
/// back to the front on a second request.
@MainActor
final class PairingWindowController: NSObject, NSWindowDelegate {
    static let shared = PairingWindowController()
    private var window: NSWindow?
    private var expiresAt: Date?
    private var onClose: (() -> Void)?

    /// - Parameters:
    ///   - qr: the first code, or `nil` when the host could not make one.
    ///   - currentQr: the code as it is now; the offer rotates every 30 s.
    ///   - onClose: runs once when the window goes, however it goes.
    func show(
        expiresAt: Date,
        qr: QrModules? = nil,
        currentQr: @escaping () -> QrModules? = { nil },
        onClose: @escaping () -> Void = {}
    ) {
        close()
        let view = PairingWindow(expiresAt: expiresAt, initialQr: qr, currentQr: currentQr)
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
        window.title = L("devices_manage.title", "My Devices & Saved")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}

/// "What Oyna stores on this Mac": the plan 14 D list and the erase button.
///
/// A separate window rather than a menu submenu: the list has sizes and paths,
/// and the destructive action at the bottom needs room to explain itself.
@MainActor
final class StoredDataWindowController {
    static let shared = StoredDataWindowController()
    private var window: NSWindow?

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: StoredDataView()))
        window.title = L("stored.title", "What Oyna stores")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
