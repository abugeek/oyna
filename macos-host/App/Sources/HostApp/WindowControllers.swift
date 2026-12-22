import AppKit
import SwiftUI

/// Hosts the pairing and trusted-device windows. Two tiny controllers instead
/// of one generic helper because each window exists at most once and must come
/// back to the front on a second request.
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
        window.title = L("stored.window_title", "What Oyna stores")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
