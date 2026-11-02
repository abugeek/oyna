import SwiftUI
import AppKit

struct MenuContent: View {
    @ObservedObject var model: HostModel
    @ObservedObject var delegate: AppDelegate

    var body: some View {
        Text(model.status.label)
            .onAppear { model.refreshEnergy() }
        Text(model.permissionsSummary)
        if !model.viewers.isEmpty {
            Text(model.viewerSummary)
        }

        Divider()

        if !model.screenRecordingGranted {
            Button("Grant Screen Recording…") { model.openScreenRecordingSettings() }
        }
        if !model.accessibilityGranted {
            Button("Grant Accessibility…") { model.openAccessibilitySettings() }
        }

        if model.isRunning {
            Button(model.isPaused ? "Resume Sharing" : "Pause Sharing") { model.togglePause() }
                .disabled(!model.canPause)
            Button("Pair a Device…") { model.pairDevice() }
            Button("Trusted Devices…") { model.showTrustedDevices() }
            Toggle("Allow access at the login window", isOn: Binding(
                get: { model.loginWindowInstalled },
                set: { model.setLoginWindowAccess($0) }
            ))
            .disabled(!model.isRunning || model.loginWindowBusy)
            if model.loginWindowBusy {
                Text(model.loginWindowStatus ?? "Working…")
            } else if let status = model.loginWindowStatus {
                Text(status)
            }
            Divider()
            Button("Stop Sharing") { model.stop() }
            Text("Port \(model.port)")
        } else {
            HStack {
                TextField("Port", text: Binding(get: { model.port },
                                                set: { model.port = $0 }))
                    .frame(width: 70)
                Button("Start Sharing") { model.start() }
            }
            Button("Pair a Device…") { model.pairDevice() }
                .disabled(!model.isRunning)
            Button("Trusted Devices…") { model.showTrustedDevices() }
            Toggle("Allow access at the login window", isOn: Binding(
                get: { model.loginWindowInstalled },
                set: { model.setLoginWindowAccess($0) }
            ))
            .disabled(!model.isRunning || model.loginWindowBusy)
        }

        Divider()

        // Plan 17 WK3: the energy check, read-only until the person clicks.
        Text(model.energy?.summary ?? "Energy settings unavailable")
        if model.energy?.wakeForNetworkOnAC == false {
            Button(model.energyBusy ? "Turning on…" : "Allow waking from the network") {
                model.enableWakeForNetwork()
            }
            .disabled(model.energyBusy)
        }

        Divider()

        // Plan 09-M6: the engine swap is opt-in until a week of daily use.
        Toggle("Use Rust engine (experimental)", isOn: Binding(
            get: { model.useRustEngine },
            set: { model.useRustEngine = $0 }
        ))

        Toggle("Start when I sign in", isOn: Binding(
            get: { delegate.loginItem.enabled },
            set: { delegate.loginItem.setEnabled($0) }
        ))
        Button("Setup…") { delegate.showOnboarding() }
        // Plan 14 D: the person can see and erase what is stored.
        Button("What Oyna Stores…") { delegate.showStoredData() }
        Button("Open Identity Folder") {
            NSWorkspace.shared.activateFileViewerSelecting([HostIdentity.defaultDeviceDirectory()])
        }

        Divider()

        Button("Quit Oyna Host") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }
}
