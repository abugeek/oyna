import AppKit
import SwiftUI

/// Shown once, on first launch. It exists to explain *why* Oyna needs Screen
/// Recording and Accessibility before macOS asks, because the system dialog
/// alone gives no reason and people reasonably refuse it.
struct OnboardingView: View {
    @ObservedObject var probe: PermissionProbe
    @ObservedObject var loginItem: LoginItem
    var onDone: () -> Void

    @State private var step: Step = .welcome
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Step { case welcome, permissions }

    var body: some View {
        ZStack {
            switch step {
            case .welcome: welcome.transition(.opacity)
            case .permissions: permissions.transition(.opacity)
            }
        }
        .frame(width: 520)
        .onAppear {
            probe.refresh()
            probe.startPolling()
            loginItem.refresh()
            // Coming back to set up again goes straight to what is missing.
            if probe.hasOnboarded { step = .permissions }
        }
        .onDisappear { probe.stopPolling() }
    }

    /// F1 step 1: the logo, one sentence and Continue.
    private var welcome: some View {
        VStack(spacing: 20) {
            OynaMark(size: 72)
                .padding(.top, 24)
            Text(L("onboarding.title", "Welcome to Oyna"))
                .font(.largeTitle.weight(.semibold))
            Text(L("onboarding.subtitle", "See and use your other devices as if you were there."))
                .font(.title3)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            Button(L("onboarding.continue", "Continue")) {
                withAnimation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion)) {
                    step = .permissions
                }
            }
            .oynaProminentButton()
            .controlSize(.large)
            .keyboardShortcut(.defaultAction)
            .accessibilityLabel(L("onboarding.continue", "Continue"))
            .padding(.bottom, 24)
        }
        .padding(32)
    }

    /// F1 step 3: permissions are explained first, then asked.
    private var permissions: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("onboarding.permissions_title", "Let your devices open this Mac"))
                .font(.title2.weight(.semibold))
            Text(L("onboarding.permissions_body",
                   "macOS asks you to allow two things. Oyna uses them only while one of your devices has this Mac open."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            permission(
                title: L("onboarding.screen_recording", "Screen Recording"),
                reason: L("onboarding.screen_recording_reason", "Sends this Mac's screen to your devices."),
                granted: probe.state.screenRecording,
                action: probe.requestScreenRecording
            )
            permission(
                title: L("onboarding.accessibility", "Accessibility"),
                reason: L("onboarding.accessibility_reason", "Lets a device you allow move the pointer and type."),
                granted: probe.state.accessibility,
                action: probe.requestAccessibility
            )

            // macOS does not always add an app to its Privacy list by itself.
            // Shown once the person has pressed Allow and something is still
            // missing, so nobody has to know about the "+" button.
            if probe.requested && !probe.state.isReady {
                notListedHelp
            }

            // Plan 02 M5: the things people are surprised by later, one step away.
            DisclosureGroup(L("onboarding.sleep_title", "Leaving this Mac on its own?")) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(L("onboarding.sleep_body", "In Settings, turn on “Reachable at the login window” so this Mac can still be opened after a restart or when nobody is signed in."))
                    Text(L("onboarding.filevault_body", "FileVault asks for the password at the Mac after a power loss or restart before Oyna can start. That cannot be done remotely. A planned restart can type it once with “sudo fdesetup authrestart”."))
                    Text(L("onboarding.wake_body", "To wake this Mac from another device, “Wake for network access” must stay on; Settings shows whether it is."))
                }
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 6)
            }

            Toggle(L("onboarding.start_at_login", "Start Oyna when I sign in"), isOn: Binding(
                get: { loginItem.enabled },
                set: { loginItem.setEnabled($0) }
            ))
            if loginItem.lastError != nil {
                Text(loginItem.statusText)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            HStack {
                Spacer()
                Button(L("onboarding.done", "Done")) {
                    probe.hasOnboarded = true
                    // The checkbox is the only say: Done must not switch on a
                    // login item the person left unchecked.
                    probe.stopPolling()
                    onDone()
                }
                .oynaProminentButton()
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .accessibilityLabel(L("onboarding.done", "Done"))
                .accessibilityHint(probe.state.isReady
                                   ? ""
                                   : L("onboarding.done_hint", "Available once both permissions are granted"))
                .disabled(!probe.state.isReady)
            }
        }
        .padding(28)
    }

    /// Offered when Oyna is not a row in System Settings: the app's own icon,
    /// which can be dragged straight into the list, and the two jumps.
    private var notListedHelp: some View {
        HStack(alignment: .center, spacing: 12) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: Bundle.main.bundlePath))
                .resizable()
                .frame(width: 40, height: 40)
                .onDrag { NSItemProvider(contentsOf: Bundle.main.bundleURL) ?? NSItemProvider() }
                .help(L("onboarding.drag_help", "Drag Oyna into the list in System Settings"))
                .accessibilityLabel(L("onboarding.drag_label", "Oyna app icon, drag it into the list"))
            VStack(alignment: .leading, spacing: 4) {
                Text(L("onboarding.not_listed", "Don't see Oyna in the list?"))
                    .font(.subheadline.weight(.semibold))
                Text(L("onboarding.not_listed_body",
                       "Drag this icon into the list, or press + under the list and choose Oyna. Then switch it on."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack {
                    if !probe.state.screenRecording {
                        Button(L("onboarding.open_screen_list", "Open Screen Recording")) {
                            probe.openScreenRecordingSettings()
                        }
                    }
                    if !probe.state.accessibility {
                        Button(L("onboarding.open_access_list", "Open Accessibility")) {
                            probe.openAccessibilitySettings()
                        }
                    }
                }
                .controlSize(.small)
            }
        }
        .padding(12)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 8))
    }

    private func permission(title: String,
                            reason: String,
                            granted: Bool,
                            action: @escaping () -> Void) -> some View {
        HStack(alignment: .top, spacing: 12) {
            // Decorative: the state is in the row's accessibility value, so
            // VoiceOver does not read "green checkmark" beside every row.
            Image(systemName: granted ? "checkmark.circle.fill" : "circle.dashed")
                .font(.title3)
                .foregroundStyle(granted ? Color.oynaAccent : .secondary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                Text(reason).font(.subheadline).foregroundStyle(.secondary)
            }
            Spacer()
            if !granted {
                Button(L("onboarding.allow", "Allow…")) { action() }
                    .accessibilityLabel(LF("onboarding.allow_label", "Allow %@", title))
                    .accessibilityHint(L("onboarding.allow_hint", "macOS asks you to confirm"))
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(LF("onboarding.permission_label", "%@. %@", title, reason))
        .accessibilityValue(granted
                            ? L("onboarding.granted", "Granted")
                            : L("onboarding.not_granted", "Not granted"))
    }
}
