import SwiftUI

/// Shown once, on first launch. It exists to explain *why* Oyna needs Screen
/// Recording and Accessibility before macOS asks, because the system dialog
/// alone gives no reason and people reasonably refuse it.
struct OnboardingView: View {
    @ObservedObject var probe: PermissionProbe
    @ObservedObject var loginItem: LoginItem
    var onDone: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("onboarding.title", "Oyna Host"))
                .font(.title2.bold())
            Text(L("onboarding.subtitle",
                   "This Mac will be reachable from your other devices. Two permissions are needed."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            permission(
                title: L("onboarding.screen_recording", "Screen Recording"),
                reason: L("onboarding.screen_recording_reason", "Sends this Mac's screen to viewers."),
                granted: probe.state.screenRecording,
                action: probe.requestScreenRecording
            )
            permission(
                title: L("onboarding.accessibility", "Accessibility"),
                reason: L("onboarding.accessibility_reason", "Lets an allowed viewer move the pointer and type."),
                granted: probe.state.accessibility,
                action: probe.requestAccessibility
            )

            // Plan 02 M5: the two things people are surprised by later. Plain
            // text, so VoiceOver reads it in one pass.
            VStack(alignment: .leading, spacing: 6) {
                Text(L("onboarding.sleep_title", "Sleeping and the login window"))
                    .font(.headline)
                Text(L("onboarding.sleep_body", "After setup, open the Oyna Host menu and turn on “Allow access at the login window” so this Mac can still be reached after a restart or when nobody is signed in."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(L("onboarding.filevault_body", "FileVault asks for the password at the Mac after a power loss or restart before Oyna can start. That cannot be done remotely. A planned restart can type it once with “sudo fdesetup authrestart”."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(L("onboarding.wake_body", "To wake this Mac from another device, “Wake for network access” must stay on; the menu shows whether it is."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Toggle(L("onboarding.start_at_login", "Start Oyna Host when I sign in"), isOn: Binding(
                get: { loginItem.enabled },
                set: { loginItem.setEnabled($0) }
            ))
            Text(loginItem.statusText)
                .font(.caption)
                .foregroundStyle(loginItem.lastError == nil ? Color.secondary : Color.red)

            HStack {
                Spacer()
                Button(L("onboarding.recheck", "Recheck")) { probe.refresh() }
                Button(L("onboarding.done", "Done")) {
                    probe.hasOnboarded = true
                    if !loginItem.enabled { loginItem.setEnabled(true) }
                    probe.stopPolling()
                    onDone()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!probe.state.isReady)
            }
        }
        .padding(24)
        .frame(width: 520)
        .onAppear {
            probe.refresh()
            probe.startPolling()
            loginItem.refresh()
            // Ask once, immediately: a menu-bar app that waits to be asked
            // twice is a menu-bar app people never finish setting up.
            if !probe.state.screenRecording { probe.requestScreenRecording() }
            if !probe.state.accessibility { probe.requestAccessibility() }
        }
        .onDisappear { probe.stopPolling() }
    }

    private func permission(title: String,
                            reason: String,
                            granted: Bool,
                            action: @escaping () -> Void) -> some View {
        HStack(alignment: .top, spacing: 12) {
            // Decorative: the state is in the row's accessibility value, so
            // VoiceOver does not read "green checkmark" beside every row.
            Image(systemName: granted ? "checkmark.circle.fill" : "circle.dashed")
                .foregroundStyle(granted ? .green : .secondary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                Text(reason).font(.subheadline).foregroundStyle(.secondary)
            }
            Spacer()
            if !granted {
                Button(L("onboarding.open_settings", "Open Settings")) { action() }
                    .accessibilityLabel(LF("onboarding.open_settings_label", "Open %@ settings", title))
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(LF("onboarding.permission_label", "%@. %@", title, reason))
        .accessibilityValue(granted
                            ? L("onboarding.granted", "Granted")
                            : L("onboarding.not_granted", "Not granted"))
    }
}
