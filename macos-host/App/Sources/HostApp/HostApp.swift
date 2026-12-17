import SwiftUI
import AppKit
import OynaHostKit
import CoreGraphics
import ApplicationServices
import OynaStreamCore

@main
struct HostApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra {
            MenuContent(model: delegate.model, delegate: delegate,
                        devices: DevicesWindowController.shared.model)
        } label: {
            MenuBarLabel(model: delegate.model)
        }
        .menuBarExtraStyle(.window)
    }
}

/// The menu-bar icon follows the sharing state without redrawing the popover.
struct MenuBarLabel: View {
    @ObservedObject var model: HostModel

    var body: some View {
        Image(nsImage: MenuBarIcon.image(watched: !model.viewers.isEmpty, paused: model.isPaused, sharing: model.isRunning))
            .accessibilityLabel("Oyna, \(model.sharingLine)")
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
    /// The trust notice: who is watching this Mac, with Pause and Stop, for as
    /// long as anyone is. The stream itself leaves Oyna's own windows out, so
    /// the notice is for the person at this Mac only.
    private let banner = SessionBanner()

    /// Opening Oyna again (Finder, Spotlight, the Dock) is how a person looks for
    /// the app. A menu-bar app with no window answered that with nothing at all,
    /// so the Devices window opens, or setup does while it is unfinished.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if probe.hasOnboarded {
            showDevices()
        } else {
            showOnboarding()
        }
        return true
    }

    /// Handoff from the iPhone or iPad: open the same device here. A menu-bar
    /// app may not be offered Handoff by macOS at all; when it is, this runs.
    func application(_ application: NSApplication, willContinueUserActivityWithType type: String) -> Bool {
        type == DeviceHandoff.activityType
    }

    func application(
        _ application: NSApplication,
        continue userActivity: NSUserActivity,
        restorationHandler: @escaping ([NSUserActivityRestoring]) -> Void
    ) -> Bool {
        guard probe.hasOnboarded,
              let handed = DeviceHandoff.read(type: userActivity.activityType, userInfo: userActivity.userInfo)
        else { return false }
        showDevices()
        DevicesWindowController.shared.model.continueHandoff(deviceID: handed.deviceID, name: handed.name)
        return true
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        LogFile.redirect()

        DevicesWindowController.shared.host = model
        DevicesWindowController.shared.probe = probe
        DevicesWindowController.shared.onSettings = { [weak self] in self?.showSettings() }
        DevicesWindowController.shared.onFixPermissions = { [weak self] in
            self?.showOnboarding(startAt: .permissions)
        }
        AppPrompter.shared.willPrompt = { NSApp.activate(ignoringOtherApps: true) }
        model.onViewersChanged = { [weak self] in self?.refreshBanner() }
        // Forget Everything must stop the host before its identity is erased,
        // or the running engine keeps serving (and rewriting) the old one.
        ForgetEverything.beforeErase = { [weak self] in
            self?.banner.hide()
            self?.model.stop()
            DevicesWindowController.shared.model.disconnect()
        }
        // A role change in Settings takes effect now, not at the next launch.
        probe.onRoleChange = { [weak self] role in self?.applyRole(role) }
        // The offer is used up once the comparison is answered; leaving the
        // countdown on screen implies an offer that no longer exists.
        AppPrompter.shared.didAnswerPairing = { _ in
            PairingWindowController.shared.close()
        }

        if !probe.hasOnboarded {
            showOnboarding(startAt: .welcome)
            return
        }
        // Owner decision (01-A4): after setup the host runs whenever the
        // person is signed in and the chosen role includes hosting.
        if probe.role.needsHostPermissions {
            let state = PermissionState.probe()
            if state.isReady {
                model.start()
            } else {
                // Missing permissions never block finishing or launching; log it
                // and open the Devices window so the home banner guides the fix.
                var missing: [String] = []
                if !state.screenRecording { missing.append("Screen Recording") }
                if !state.accessibility { missing.append("Accessibility") }
                log("app: not starting host yet: needs \(missing.joined(separator: " and "))")
                showDevices()
            }
        }
    }

    func showOnboarding(startAt startStep: OnboardingStep? = nil) {
        probe.refresh()
        probe.startPolling()
        loginItem.refresh()

        let view = OnboardingView(
            probe: probe,
            loginItem: loginItem,
            model: model,
            startStep: startStep,
            onFindNearby: { [weak self] in self?.showDevices() },
            onDone: { [weak self] in self?.closeOnboarding() }
        )
        if let window = onboardingWindow {
            window.contentViewController = NSHostingController(rootView: view)
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = L("onboarding.window_title", "Welcome to Oyna")
        window.styleMask = [.titled, .closable, .fullSizeContentView]
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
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
        // Done means "set up", not "set up and remember to relaunch". Starting
        // only from applicationDidFinishLaunching left a menu-bar app that
        // looked healthy and served nothing until the next launch (measured
        // 2026-11-02: permissions granted, window closed, port 5901 silent).
        if probe.role.needsHostPermissions, PermissionState.probe().isReady, !model.isRunning {
            model.start()
        }
    }

    func pairDevice() {
        model.pairDevice()
    }

    /// The viewer role: one app that can also watch another computer.
    func showDevices() {
        DevicesWindowController.shared.show()
    }

    func showSettings() {
        SettingsWindowController.shared.show(SettingsView(
            model: model,
            loginItem: loginItem,
            probe: probe,
            onManageDevices: { [weak self] in self?.showTrustedDevices() },
            onStoredData: { [weak self] in self?.showStoredData() },
            onReplayOnboarding: { [weak self] in self?.showOnboarding(startAt: .welcome) },
            onGetToKnow: { [weak self] in self?.showGetToKnow() },
            report: { [weak self] in self?.reportText() ?? "" }
        ))
    }

    func showGetToKnow() {
        GetToKnowWindowController.shared.show()
    }

    func sendFilesToViewer() {
        DevicesWindowController.shared.sendFiles()
    }

    func showTrustedDevices() {
        model.showTrustedDevices()
    }

    /// Pilot diagnostics: state, permissions, log paths and the host log tail.
    func copyDiagnostics() {
        Diagnostics.copy(reportText())
    }

    /// The text behind Help → Send a Report…: state, permissions and the log tail.
    func reportText() -> String {
        Diagnostics.text(
            status: model.status.label,
            port: model.port,
            viewers: model.viewers,
            paused: model.isPaused,
            screenRecording: model.screenRecordingGranted,
            accessibility: model.accessibilityGranted,
            loginWindow: model.loginWindowInstalled,
            startAtLogin: loginItem.enabled
        )
    }

    /// Plan 14 D: what is on disk, and the erase button.
    func showStoredData() {
        StoredDataWindowController.shared.show()
    }

    /// Shows, updates or hides the trust notice to match who is watching.
    private func refreshBanner() {
        let model = self.model
        banner.update(viewers: model.viewers,
                      isPaused: model.isPaused,
                      onPause: { model.togglePause() },
                      onStop: { model.stop() })
    }

    /// Hosting follows the role: a role that shares this Mac starts the host
    /// when the permissions are there, and "View other screens" stops it.
    func applyRole(_ role: OynaRole) {
        guard probe.hasOnboarded else { return }
        if role.needsHostPermissions {
            if !model.isRunning {
                if PermissionState.probe().isReady {
                    model.start()
                } else {
                    showOnboarding(startAt: .permissions)
                }
            }
        } else if model.isRunning {
            model.stop()
        }
    }
}

/// Why a login-window change was refused by the daemon's reply.
enum LoginWindowChangeError: Error, CustomStringConvertible {
    case unexpectedReply

    var description: String {
        "the privileged daemon answered with an unexpected reply"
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
    /// Plan 02: whether the login-window agent is installed.
    @Published private(set) var loginWindowInstalled = LoginWindowInstaller().isInstalled
    /// A login-window change is in flight (the daemon may start on demand).
    @Published private(set) var loginWindowBusy = false
    /// What the last login-window change said, shown in the menu.
    @Published private(set) var loginWindowStatus: String?
    /// Energy settings for the wake check (plan 17 WK3); read-only until the
    /// person presses the button.
    @Published private(set) var energy = EnergySettings.read()
    /// A wake-setting change is in flight.
    @Published private(set) var energyBusy = false
    @Published var port: String = String(EngineConfiguration.defaultPort) {
        didSet { port = port.filter(\.isNumber) }
    }
    @Published private(set) var deviceName: String
    /// The last "Sending to …" or "Sent 2 files to …" line, shown under the
    /// watching card for a few seconds.
    @Published private(set) var sendFilesLine: String?
    private var sendFilesLineClear: DispatchWorkItem?

    /// Called after the viewer list changes so the delegate can redraw the
    /// banner; kept out of `Published` because the banner is AppKit.
    var onViewersChanged: (() -> Void)?

    /// The one engine behind the menu bar (plan 09-M6).
    private let engine: HostEngine = RustEngine()
    private var configuration = EngineConfiguration(deviceDirectory: HostIdentity.defaultDeviceDirectory())
    private let storeLock: DeviceStoreLock

    init() {
        let dir = HostIdentity.defaultDeviceDirectory()
        storeLock = DeviceStoreLock(deviceDirectory: dir)
        let resolvedName = TrustedDeviceStore.deviceName(at: dir)
        self.deviceName = resolvedName
        self.configuration.serviceName = resolvedName
        configureEngine()
        // Every Remove in the app goes through the running engine, or the
        // removed device kept connecting until the host restarted.
        TrustedDeviceStore.runningHostForget = { [engine] key in
            try engine.forgetDevice(publicKey: key)
        }
        // So are permission, ask-each-time and nickname changes: the engine
        // decides with its own copy of the trust store.
        TrustedDeviceStore.runningHostEdit = { [engine] key, edit in
            try engine.editDevice(publicKey: key, edit)
        }
    }

    func updateDeviceName(_ name: String) throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        try TrustedDeviceStore.setDeviceName(trimmed, at: configuration.deviceDirectory)
        deviceName = trimmed
        configuration.serviceName = trimmed
        if isRunning {
            stop()
            start()
        }
    }

    private func configureEngine() {
        engine.onChange = { [weak self] status in
            guard let self else { return }
            self.status = status
            self.isPaused = self.engine.isPaused
        }
        engine.onViewers = { [weak self] viewers in
            guard let self else { return }
            // Announced once the engine has said who it is, so the voice
            // says a name rather than "a guest" a moment too early.
            let known = Set(self.viewers.filter(\.identified).map(\.peer))
            let newlyKnown = viewers.filter { $0.identified && !known.contains($0.peer) }
            let arrived = !newlyKnown.isEmpty
            let left = viewers.count < self.viewers.count
            self.viewers = viewers
            SessionHistoryStore.shared.update(viewers: viewers)
            self.onViewersChanged?()
            // Plan 15 AX2: someone watching is the one change a person at this
            // Mac must hear about without looking at the menu bar.
            if arrived, let newest = newlyKnown.last {
                Announce.say("\(newest.displayName) is now watching this Mac", urgent: true)
            } else if left, viewers.isEmpty {
                Announce.say("No one is watching this Mac")
            }
        }
        engine.onFilesReceived = { [weak self] peer, saved, names in
            SessionHistoryStore.shared.filesReceived(peer: peer, saved: Int(saved))
            self?.showFilesReceived(peer: peer, saved: saved, names: names)
        }
        engine.onFilesSent = { [weak self] _, sentence in
            Announce.say(sentence)
            self?.showSendFilesLine(sentence)
        }
    }

    /// Picks files and offers them to the connected device (one of My
    /// Devices); the device saves them where its owner finds them.
    func pickAndSendFiles() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = L("send_files.prompt", "Send")
        panel.message = L("send_files.message", "Choose files to send to the connected device.")
        NSApp.activate(ignoringOtherApps: true)
        guard panel.runModal() == .OK, !panel.urls.isEmpty else { return }
        do {
            let name = try engine.sendFiles(panel.urls)
            let count = panel.urls.count
            showSendFilesLine(count == 1
                ? LF("send_files.sending_one", "Sending 1 file to %@…", name)
                : String(format: L("send_files.sending_many", "Sending %d files to %@…"), count, name))
        } catch SendFilesFailure.busy {
            showSendFilesLine(L("send_files.busy", "Files are already on their way. Try again when they arrive."))
        } catch {
            showSendFilesLine(L("send_files.no_device",
                                "Connect from one of your devices first, then send files to it."))
        }
    }

    private func showSendFilesLine(_ line: String) {
        sendFilesLineClear?.cancel()
        sendFilesLine = line
        let clear = DispatchWorkItem { [weak self] in self?.sendFilesLine = nil }
        sendFilesLineClear = clear
        // A transfer can take a while; the result replaces the line when it
        // comes, and either stays long enough to read.
        DispatchQueue.main.asyncAfter(deadline: .now() + 12, execute: clear)
    }

    /// Plan 06 M4: say files arrived, offer Finder, open nothing.
    private func showFilesReceived(peer: String, saved: UInt16, names: [String]) {
        let noun = saved == 1 ? "file" : "files"
        Announce.say("Received \(saved) \(noun) from \(peer)")
        FileBanner.shared.show(peer: peer, saved: saved) {
            let directory = FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent("Downloads/Oyna", isDirectory: true)
            let urls = names.map { directory.appendingPathComponent($0) }
            let existing = urls.filter { FileManager.default.fileExists(atPath: $0.path) }
            NSWorkspace.shared.activateFileViewerSelecting(existing.isEmpty ? [directory] : existing)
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

    var needsPermissions: Bool {
        !screenRecordingGranted || !accessibilityGranted
    }

    /// One plain line for this Mac's sharing state (§3 words).
    var sharingLine: String {
        switch status {
        case .failed:
            return L("this_mac.failed", "Sharing stopped unexpectedly. Turn it on again.")
        case .stopped:
            return needsPermissions
                ? L("this_mac.needs_permission", "Off · Needs your permission")
                : L("this_mac.off", "Off · Your devices can't see this Mac")
        case .running:
            if isPaused { return L("banner.paused_title", "Sharing paused") }
            if !viewers.isEmpty { return viewerSummary }
            return L("this_mac.on", "On · Your devices can open this Mac")
        }
    }

    var viewerSummary: String {
        guard !viewers.isEmpty else { return L("this_mac.nobody", "No one is watching") }
        if viewers.count == 1 { return LF("banner.viewer_one", "%@ is watching", viewers[0].displayName) }
        return LF("banner.viewers_many", "%d devices are watching", viewers.count)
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
        configuration.port = UInt16(port) ?? EngineConfiguration.defaultPort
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
        SessionHistoryStore.shared.update(viewers: [])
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
        pairDevice(attemptsLeft: 40)
    }

    /// "Show pairing code" right after `start()` used to fail with "not
    /// running", because the host starts off the main thread. Wait for it, up
    /// to about ten seconds, before saying pairing could not start.
    private func pairDevice(attemptsLeft: Int) {
        do {
            let expiry = try engine.openPairingOffer()
            // The same offer, drawn as a code a phone can scan. A host that
            // cannot make one still pairs by comparing the six digits. The
            // scan offer rotates every 30 s, so the window asks for the
            // current code while it is open, and closes the offer when it goes.
            let engine = self.engine
            PairingWindowController.shared.show(
                expiresAt: expiry,
                qr: engine.openScanOffer(),
                currentQr: { engine.scanOfferQr() },
                onClose: { engine.closeScanOffer() }
            )
            // Close by itself when the two minutes run out, so the window never
            // outlives the offer it describes.
            let delay = max(0, expiry.timeIntervalSinceNow)
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                PairingWindowController.shared.close(ifExpiringAt: expiry)
            }
        } catch RustEngine.EngineError.starting where attemptsLeft > 0 {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
                self?.pairDevice(attemptsLeft: attemptsLeft - 1)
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

    /// Turns login-window access on or off (plan 02 M2).
    ///
    /// Enabling registers the privileged daemon, asks it to install the agent
    /// (which creates the helper identity), and trusts the helper's key on this
    /// Mac's live `CoreDevice`. Both halves need the person's unlock, so this
    /// runs off the main thread and reports what happened in the menu.
    /// Re-reads `pmset` when the menu opens; never changes anything.
    func refreshEnergy() {
        energy = EnergySettings.read()
    }

    /// Applies "Wake for network access" through the daemon, after a click.
    func enableWakeForNetwork() {
        guard !energyBusy else { return }
        energyBusy = true
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let outcome: Result<Bool, Error>
            do {
                let reply = try PrivilegedClient().setWakeForNetwork(true)
                switch reply {
                case .wakeForNetwork(let enabled):
                    outcome = .success(enabled)
                case .failed(let message):
                    throw PrivilegedClientError.daemon(message)
                default:
                    throw PrivilegedClientError.unexpectedReply
                }
            } catch {
                outcome = .failure(error)
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.energyBusy = false
                self.refreshEnergy()
                switch outcome {
                case .success(let enabled):
                    Announce.say(enabled
                        ? "This Mac can now be woken from the network"
                        : "The Mac did not accept the wake setting")
                case .failure(let error):
                    log("app: wake setting failed: \(error)")
                    let alert = NSAlert()
                    alert.messageText = "Could not change the wake setting"
                    alert.informativeText = "\(error)"
                    alert.alertStyle = .warning
                    alert.addButton(withTitle: "OK")
                    alert.runModal()
                }
            }
        }
    }

    func setLoginWindowAccess(_ enabled: Bool) {
        guard !loginWindowBusy else { return }
        guard isRunning else {
            loginWindowStatus = "Start sharing first"
            loginWindowInstalled = LoginWindowInstaller().isInstalled
            return
        }
        guard let hostKey = engine.publicKey,
              let advertisingKey = engine.advertisingKey else {
            loginWindowStatus = "The host identity is not open yet"
            return
        }
        loginWindowBusy = true
        loginWindowStatus = enabled ? "Installing…" : "Removing…"
        // The trust step asks for Touch ID; the prompt belongs to this app, so
        // bring it forward rather than leaving the dialog behind other windows.
        NSApp.activate(ignoringOtherApps: true)
        let engine = engine
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let outcome: Result<Bool, Error>
            do {
                if enabled {
                    try LoginWindowService.register()
                    func install() throws -> PrivilegedReply {
                        try PrivilegedClient().installLoginWindow(
                            hostPublicKey: hostKey,
                            advertisingKey: advertisingKey
                        )
                    }
                    // A helper identity left over from an earlier rig run was
                    // a copy of this app's identity, and the device store
                    // refuses to trust the app's own key as a sibling (the
                    // daemon refuses to install it). Forget that identity and
                    // let the installer create a fresh one, once.
                    func staleHelper(_ reply: PrivilegedReply) -> Bool {
                        switch reply {
                        case .installed(let helperKey, _):
                            return helperKey == hostKey
                        case .failed(let message):
                            return message.localizedCaseInsensitiveContains("own key")
                        default:
                            return false
                        }
                    }
                    var reply = try install()
                    if staleHelper(reply) {
                        log("app: stale login-window identity; forgetting it")
                        _ = try PrivilegedClient().removeLoginWindow(forgetIdentity: true)
                        reply = try install()
                    }
                    switch reply {
                    case .installed(let helperKey, _):
                        try engine.addLocalSibling(peerKey: helperKey, name: "Oyna at login window")
                        outcome = .success(true)
                    case .failed(let message):
                        // Keep the daemon's reason: "unexpected reply" hid a
                        // real installation failure from the person.
                        throw PrivilegedClientError.daemon(message)
                    default:
                        throw LoginWindowChangeError.unexpectedReply
                    }
                } else {
                    let reply = try PrivilegedClient().removeLoginWindow(forgetIdentity: false)
                    if case .failed(let message) = reply {
                        throw PrivilegedClientError.daemon(message)
                    }
                    guard case .removed = reply else {
                        throw LoginWindowChangeError.unexpectedReply
                    }
                    outcome = .success(false)
                }
            } catch {
                outcome = .failure(error)
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.loginWindowBusy = false
                self.loginWindowInstalled = LoginWindowInstaller().isInstalled
                switch outcome {
                case .success(let installed):
                    self.loginWindowStatus = installed
                        ? "The Mac can be reached at the login window"
                        : "Login-window access is off"
                    Announce.say(installed
                        ? "This Mac can now be reached at the login window"
                        : "Login window access is off")
                case .failure(let error):
                    self.loginWindowStatus = "\(error)"
                    self.reportLoginWindowFailure(error)
                }
            }
        }
    }

    private func reportLoginWindowFailure(_ error: Error) {
        log("app: login-window change failed: \(error)")
        let alert = NSAlert()
        alert.messageText = "Could not change login-window access"
        if LoginWindowService.status == .requiresApproval {
            alert.informativeText = """
                Approve “Oyna” in System Settings > General > Login Items, \
                then turn the switch on again.

                \(error)
                """
            alert.addButton(withTitle: "Open Login Items")
            alert.addButton(withTitle: "OK")
            if alert.runModal() == .alertFirstButtonReturn {
                LoginWindowService.openApprovalSettings()
            }
        } else {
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
        SettingsDragHelper.shared.start(title: L("onboarding.screen_recording", "Screen Recording")) {
            CGPreflightScreenCaptureAccess()
        }
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    }

    func openAccessibilitySettings() {
        SettingsDragHelper.shared.start(title: L("onboarding.accessibility", "Accessibility")) {
            AXIsProcessTrusted()
        }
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
