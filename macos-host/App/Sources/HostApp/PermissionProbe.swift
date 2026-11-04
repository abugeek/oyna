import ApplicationServices
import CoreGraphics
import Foundation
import SwiftUI

/// Reads the two grants the host needs. Both probes are preflight calls: they
/// never prompt, so the onboarding window can poll them once a second and pick
/// up a grant the moment the person returns from System Settings.
public struct PermissionState: Equatable {
    public var screenRecording: Bool
    public var accessibility: Bool

    public var isReady: Bool { screenRecording && accessibility }

    public static func probe() -> PermissionState {
        PermissionState(screenRecording: CGPreflightScreenCaptureAccess(),
                        accessibility: AXIsProcessTrusted())
    }
}

/// Tracks the grants and the "already onboarded" flag. The flag is what makes
/// the window show exactly once: it is written after the person finishes
/// onboarding, and the menu bar stays the only surface after that.
@MainActor
public final class PermissionProbe: ObservableObject {
    @Published public private(set) var state = PermissionState.probe()
    @Published public var hasOnboarded: Bool {
        didSet { defaults.set(hasOnboarded, forKey: Self.onboardedKey) }
    }

    private static let onboardedKey = "oyna.abugeek.macos.onboarded"
    private let defaults: UserDefaults
    private var timer: Timer?

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        self.hasOnboarded = defaults.bool(forKey: Self.onboardedKey) || defaults.bool(forKey: "dev.oyna.hostapp.onboarded")
    }

    public func refresh() {
        let next = PermissionState.probe()
        if next != state { state = next }
    }

    /// Polls while onboarding is on screen and stops as soon as both grants
    /// are in place, so the app is idle after the first run.
    public func startPolling(every interval: TimeInterval = 1) {
        stopPolling()
        let timer = Timer(timeInterval: interval, repeats: true) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.refresh()
                if self.state.isReady { self.stopPolling() }
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    public func stopPolling() {
        timer?.invalidate()
        timer = nil
    }

    public func requestScreenRecording() {
        // `CGRequestScreenCaptureAccess` puts the app in the list and shows the
        // system prompt; the person then allows it without leaving the app.
        // It blocks until answered, so it runs off the main thread.
        DispatchQueue.global(qos: .userInitiated).async {
            let granted = CGRequestScreenCaptureAccess()
            DispatchQueue.main.async { [weak self] in
                self?.refresh()
                if !granted {
                    self?.open("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                }
            }
        }
    }

    public func requestAccessibility() {
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
        // The system prompt owns the jump to Settings; opening the pane again
        // here would stack two windows in front of the person.
    }

    private func open(_ url: String) {
        guard let target = URL(string: url) else { return }
        NSWorkspace.shared.open(target)
    }
}
