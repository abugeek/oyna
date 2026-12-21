import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit
import SwiftUI

/// Which role this Mac plays in Oyna (task 28 onboarding step `role`).
public enum OynaRole: String, CaseIterable, Codable, Sendable {
    case host
    case viewer
    case both

    public var needsHostPermissions: Bool {
        self != .viewer
    }
}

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

/// Tracks the grants, chosen role, onboarding version and first-use hints
/// (task 28).
@MainActor
public final class PermissionProbe: ObservableObject {
    public static let currentOnboardingVersion = 1

    @Published public private(set) var state = PermissionState.probe()
    /// True once the person has pressed an Allow button, so the window can offer
    /// the "not in the list?" help only when it is needed.
    @Published public private(set) var requested = false
    @Published public var hasOnboarded: Bool {
        didSet {
            defaults.set(hasOnboarded, forKey: Self.onboardedKey)
            if hasOnboarded && onboardingVersionDone < Self.currentOnboardingVersion {
                onboardingVersionDone = Self.currentOnboardingVersion
            }
        }
    }
    @Published public var onboardingVersionDone: Int {
        didSet { defaults.set(onboardingVersionDone, forKey: Self.onboardingVersionKey) }
    }
    @Published public var role: OynaRole {
        didSet {
            defaults.set(role.rawValue, forKey: Self.roleKey)
            if role != oldValue { onRoleChange?(role) }
        }
    }
    /// Runs after the person picks another role, so hosting can follow it.
    public var onRoleChange: ((OynaRole) -> Void)?
    @Published public private(set) var hintsSeen: Set<String>

    private static let onboardedKey = "oyna.abugeek.macos.onboarded"
    private static let onboardingVersionKey = "oyna.abugeek.macos.onboardingVersionDone"
    private static let roleKey = "oyna.abugeek.macos.role"
    private static let hintsSeenKey = "oyna.abugeek.macos.hintsSeen"

    private let defaults: UserDefaults
    private var timer: Timer?

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        self.hasOnboarded = defaults.bool(forKey: Self.onboardedKey)
            || defaults.bool(forKey: "dev.oyna.hostapp.onboarded")
        self.onboardingVersionDone = defaults.integer(forKey: Self.onboardingVersionKey)
        if let rawRole = defaults.string(forKey: Self.roleKey),
           let parsed = OynaRole(rawValue: rawRole) {
            self.role = parsed
        } else {
            self.role = .both
        }
        let savedHints = defaults.stringArray(forKey: Self.hintsSeenKey) ?? []
        self.hintsSeen = Set(savedHints)
    }

    public var isReadyForRole: Bool {
        !role.needsHostPermissions || state.isReady
    }

    public func hasSeenHint(_ id: String) -> Bool {
        hintsSeen.contains(id)
    }

    public func markHintSeen(_ id: String) {
        guard !hintsSeen.contains(id) else { return }
        hintsSeen.insert(id)
        defaults.set(Array(hintsSeen).sorted(), forKey: Self.hintsSeenKey)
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
