import SwiftUI
import AppKit
import OynaHostKit
import CoreGraphics
import ApplicationServices

@main
struct HostApp: App {
    @StateObject private var model = HostModel()

    var body: some Scene {
        MenuBarExtra {
            MenuContent(model: model)
        } label: {
            Image(systemName: model.statusSymbol)
                .accessibilityLabel("Oyna Host, \(model.status.label)")
        }
        .menuBarExtraStyle(.menu)
    }
}

/// Menu-bar state and the two permission probes the menu reports. The probes
/// are preflight calls only: they never trigger a prompt, so opening the menu
/// cannot surprise the person with a system dialog.
@MainActor
final class HostModel: ObservableObject {
    @Published private(set) var status: EngineStatus = .stopped
    @Published private(set) var screenRecordingGranted = CGPreflightScreenCaptureAccess()
    @Published private(set) var accessibilityGranted = AXIsProcessTrusted()
    @Published var port: String = "5901" {
        didSet { port = port.filter(\.isNumber) }
    }

    private let engine: HostEngine = SwiftKitEngine()
    private var configuration = EngineConfiguration(deviceDirectory: HostIdentity.defaultDeviceDirectory())

    init() {
        engine.onChange = { [weak self] status in
            guard let self else { return }
            self.status = status
        }
    }

    var isRunning: Bool {
        if case .running = status { return true }
        return false
    }

    var statusSymbol: String {
        switch status {
        case .running: return "menubar.rectangle"
        case .failed: return "exclamationmark.triangle"
        case .stopped: return "menubar.rectangle"
        }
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
        do {
            try engine.start(configuration)
        } catch {
            status = .failed(error.localizedDescription)
        }
    }

    func stop() {
        engine.stop()
        status = .stopped
    }

    func toggle() {
        isRunning ? stop() : start()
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
