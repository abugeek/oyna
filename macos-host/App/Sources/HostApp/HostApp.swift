import SwiftUI
import AppKit
import OynaHostKit
import CoreGraphics
import ApplicationServices

@main
struct HostApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra {
            MenuContent(model: delegate.model, delegate: delegate)
        } label: {
            Image(systemName: delegate.model.statusSymbol)
                .accessibilityLabel("Oyna Host, \(delegate.model.status.label)")
        }
        .menuBarExtraStyle(.menu)
    }
}

/// Owns the one window the app ever shows. AppKit rather than a SwiftUI
/// `Window` scene because the window must appear exactly once, on first launch,
/// and never again after the person finishes onboarding.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, ObservableObject {
    let probe = PermissionProbe()
    let loginItem = LoginItem()
    let model = HostModel()
    private var onboardingWindow: NSWindow?
    private let banner = SessionBanner()

    func applicationDidFinishLaunching(_ notification: Notification) {
        LogFile.redirect()

        model.onViewersChanged = { [weak self] in self?.refreshBanner() }
        AppPrompter.shared.willPrompt = { NSApp.activate(ignoringOtherApps: true) }
        // The offer is used up once the comparison is answered; leaving the
        // countdown on screen implies an offer that no longer exists.
        AppPrompter.shared.didAnswerPairing = { _ in
            PairingWindowController.shared.close()
        }

        if !probe.hasOnboarded {
            showOnboarding()
            return
        }
        // Owner decision (01-A4): after setup the host runs whenever the
        // person is signed in, without them opening anything.
        if PermissionState.probe().isReady {
            model.start()
        }
    }

    func showOnboarding() {
        probe.refresh()
        probe.startPolling()
        loginItem.refresh()

        if let window = onboardingWindow {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let view = OnboardingView(probe: probe, loginItem: loginItem) { [weak self] in
            self?.closeOnboarding()
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = "Welcome to Oyna Host"
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        onboardingWindow = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func closeOnboarding() {
        probe.stopPolling()
        onboardingWindow?.close()
        onboardingWindow = nil
    }

    func pairDevice() {
        model.pairDevice()
    }

    func showTrustedDevices() {
        model.showTrustedDevices()
    }

    /// Plan 14 D: what is on disk, and the erase button.
    func showStoredData() {
        StoredDataWindowController.shared.show()
    }

    /// Redraws the floating banner: shown for the first viewer, hidden when
    /// the last one leaves, and never while the host is stopped.
    private func refreshBanner() {
        banner.update(viewers: model.viewers,
                      isPaused: model.isPaused,
                      onPause: { [weak self] in self?.model.togglePause() },
                      onStop: { [weak self] in self?.model.stop() })
    }
}

/// Menu-bar state and the two permission probes the menu reports. The probes
/// are preflight calls only: they never trigger a prompt, so opening the menu
/// cannot surprise the person with a system dialog.
@MainActor
final class HostModel: ObservableObject {
    @Published private(set) var status: EngineStatus = .stopped
    @Published private(set) var viewers: [ViewerSession] = []
    @Published private(set) var isPaused = false
    @Published private(set) var screenRecordingGranted = CGPreflightScreenCaptureAccess()
    @Published private(set) var accessibilityGranted = AXIsProcessTrusted()
    @Published var port: String = "5901" {
        didSet { port = port.filter(\.isNumber) }
    }

    /// Called after the viewer list changes so the delegate can redraw the
    /// banner; kept out of `Published` because the banner is AppKit.
    var onViewersChanged: (() -> Void)?

    private let engine: SwiftKitEngine = SwiftKitEngine()
    private var configuration = EngineConfiguration(deviceDirectory: HostIdentity.defaultDeviceDirectory())
    private let storeLock: DeviceStoreLock

    init() {
        storeLock = DeviceStoreLock(deviceDirectory: HostIdentity.defaultDeviceDirectory())
        engine.onChange = { [weak self] status in
            guard let self else { return }
            self.status = status
            self.isPaused = self.engine.isPaused
        }
        engine.onViewers = { [weak self] viewers in
            guard let self else { return }
            let arrived = viewers.count > self.viewers.count
            let left = viewers.count < self.viewers.count
            self.viewers = viewers
            self.onViewersChanged?()
            // Plan 15 AX2: someone watching is the one change a person at this
            // Mac must hear about without looking at the menu bar.
            if arrived, let newest = viewers.last {
                Announce.say("\(newest.peer) is now watching this Mac", urgent: true)
            } else if left, viewers.isEmpty {
                Announce.say("No one is watching this Mac")
            }
        }
    }

    var isRunning: Bool {
        if case .running = status { return true }
        return false
    }

    var statusSymbol: String {
        switch status {
        case .running: return isPaused ? "pause.circle" : "menubar.rectangle"
        case .failed: return "exclamationmark.triangle"
        case .stopped: return "menubar.rectangle"
        }
    }

    var viewerSummary: String {
        guard !viewers.isEmpty else { return "No one is watching" }
        if viewers.count == 1 { return "\(viewers[0].peer) is watching" }
        return "\(viewers.count) viewers"
    }

    var permissionsSummary: String {
        var missing: [String] = []
        if !screenRecordingGranted { missing.append("Screen Recording") }
        if !accessibilityGranted { missing.append("Accessibility") }
        return missing.isEmpty ? "Permissions granted" : "Needs \(missing.joined(separator: " and "))"
    }

    func refreshPermissions() {
        screenRecordingGranted = CGPreflightScreenCaptureAccess()
        accessibilityGranted = AXIsProcessTrusted()
    }

    func start() {
        refreshPermissions()
        configuration.port = UInt16(port) ?? 5901
        log("app: starting host on port \(configuration.port)")
        do {
            try storeLock.acquire()
            try engine.start(configuration)
            isPaused = engine.isPaused
        } catch {
            storeLock.release()
            log("app: start failed: \(error)")
            status = .failed(error.localizedDescription)
        }
    }

    func stop() {
        log("app: stopping host")
        engine.stop()
        storeLock.release()
        isPaused = false
        viewers = []
        status = .stopped
        onViewersChanged?()
    }

    func toggle() {
        isRunning ? stop() : start()
    }

    func pause() {
        engine.setPaused(true)
        isPaused = true
        onViewersChanged?()
        Announce.say("Sharing paused. Viewers keep the last picture.", urgent: true)
    }

    func resume() {
        engine.setPaused(false)
        isPaused = false
        onViewersChanged?()
        Announce.say("Sharing resumed")
    }

    func togglePause() {
        isPaused ? resume() : pause()
    }

    /// Opens a two-minute pairing offer and shows a window while it lasts, so
    /// the person knows the offer is live without opening a terminal.
    func pairDevice() {
        do {
            let expiry = try engine.openPairingOffer()
            PairingWindowController.shared.show(expiresAt: expiry)
            // Close by itself when the two minutes run out, so the window never
            // outlives the offer it describes.
            let delay = max(0, expiry.timeIntervalSinceNow)
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                PairingWindowController.shared.close()
            }
        } catch {
            let alert = NSAlert()
            alert.messageText = "Could not start pairing"
            alert.informativeText = "\(error)"
            alert.alertStyle = .warning
            alert.addButton(withTitle: "OK")
            alert.runModal()
        }
    }

    func showTrustedDevices() {
        TrustedDevicesWindowController.shared.show(directory: configuration.deviceDirectory)
    }

    func openScreenRecordingSettings() {
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    }

    func openAccessibilitySettings() {
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
    }

    private func open(_ url: String) {
        guard let target = URL(string: url) else { return }
        NSWorkspace.shared.open(target)
        // Give System Settings a moment, then re-read the grants so the menu
        // stops claiming a permission the person just gave.
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            self?.refreshPermissions()
        }
    }
}
