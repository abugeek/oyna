import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit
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
    /// True once the person has pressed an Allow button, so the window can offer
    /// the "not in the list?" help only when it is needed.
    @Published public private(set) var requested = false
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
        requested = true
        guideDrag(title: L("onboarding.screen_recording", "Screen Recording")) { $0.screenRecording }
        // The system asks first, in its own box. Oyna must not open System
        // Settings itself here: that window lands on top of the box and the
        // person never sees the question (the first-run bug of 2026-11-08).
        // `CGRequestScreenCaptureAccess` can block until answered, so it runs
        // off the main thread; the one-second poll picks up the answer.
        DispatchQueue.global(qos: .userInitiated).async {
            _ = CGRequestScreenCaptureAccess()
            SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { _, _ in }
        }
    }

    /// Opens the Screen Recording list. A second press of Allow, after the
    /// system has already asked once, goes straight here.
    public func openScreenRecordingSettings() {
        guideDrag(title: L("onboarding.screen_recording", "Screen Recording")) { $0.screenRecording }
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    }

    public func openAccessibilitySettings() {
        guideDrag(title: L("onboarding.accessibility", "Accessibility")) { $0.accessibility }
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
    }

    public func requestAccessibility() {
        requested = true
        guideDrag(title: L("onboarding.accessibility", "Accessibility")) { $0.accessibility }
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
        // The system prompt owns the jump to Settings; opening the pane again
        // here would stack two windows in front of the person.
    }

    /// Shows the drag strip under System Settings until `granted` says yes.
    private func guideDrag(title: String, granted: @escaping (PermissionState) -> Bool) {
        SettingsDragHelper.shared.start(title: title) { [weak self] in
            guard let self else { return true }
            self.refresh()
            return granted(self.state)
        }
    }

    func open(_ url: String) {
        guard let target = URL(string: url) else { return }
        NSWorkspace.shared.open(target)
    }
}
