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
            Text("Oyna Host")
                .font(.title2.bold())
            Text("This Mac will be reachable from your other devices. Two permissions are needed.")
                .foregroundStyle(.secondary)

            permission(
                title: "Screen Recording",
                reason: "Sends this Mac's screen to viewers.",
                granted: probe.state.screenRecording,
                action: probe.requestScreenRecording
            )
            permission(
                title: "Accessibility",
                reason: "Lets an allowed viewer move the pointer and type.",
                granted: probe.state.accessibility,
                action: probe.requestAccessibility
            )

            Toggle("Start Oyna Host when I sign in", isOn: Binding(
                get: { loginItem.enabled },
                set: { loginItem.setEnabled($0) }
            ))
            Text(loginItem.statusText)
                .font(.caption)
                .foregroundStyle(loginItem.lastError == nil ? Color.secondary : Color.red)

            HStack {
                Spacer()
                Button("Recheck") { probe.refresh() }
                Button("Done") {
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
        .frame(width: 480)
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
                Button("Open Settings") { action() }
                    .accessibilityLabel("Open \(title) settings")
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(title). \(reason)")
        .accessibilityValue(granted ? "Granted" : "Not granted")
    }
}
