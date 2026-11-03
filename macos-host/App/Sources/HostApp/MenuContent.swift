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

        Button(L("menu.devices", "Devices…")) { delegate.showDevices() }

        Divider()

        if !model.screenRecordingGranted {
            Button(L("menu.grant_screen_recording", "Grant Screen Recording…")) { model.openScreenRecordingSettings() }
        }
        if !model.accessibilityGranted {
            Button(L("menu.grant_accessibility", "Grant Accessibility…")) { model.openAccessibilitySettings() }
        }

        if model.isRunning {
            Button(model.isPaused
                   ? L("menu.resume_sharing", "Resume Sharing")
                   : L("menu.pause_sharing", "Pause Sharing")) { model.togglePause() }
            Button(L("menu.pair_device", "Pair a Device…")) { model.pairDevice() }
            Button(L("menu.trusted_devices", "Trusted Devices…")) { model.showTrustedDevices() }
            Toggle(L("menu.allow_login_window", "Allow access at the login window"), isOn: Binding(
                get: { model.loginWindowInstalled },
                set: { model.setLoginWindowAccess($0) }
            ))
            .disabled(!model.isRunning || model.loginWindowBusy)
            if model.loginWindowBusy {
                Text(model.loginWindowStatus ?? L("menu.working", "Working…"))
            } else if let status = model.loginWindowStatus {
                Text(status)
            }
            Divider()
            Button(L("menu.stop_sharing", "Stop Sharing")) { model.stop() }
            Text(LF("menu.port_value", "Port %@", model.port))
        } else {
            HStack {
                TextField(L("menu.port_field", "Port"), text: Binding(get: { model.port },
                                                                     set: { model.port = $0 }))
                    .frame(width: 70)
                Button(L("menu.start_sharing", "Start Sharing")) { model.start() }
            }
            Button(L("menu.pair_device", "Pair a Device…")) { model.pairDevice() }
                .disabled(!model.isRunning)
            Button(L("menu.trusted_devices", "Trusted Devices…")) { model.showTrustedDevices() }
            Toggle(L("menu.allow_login_window", "Allow access at the login window"), isOn: Binding(
                get: { model.loginWindowInstalled },
                set: { model.setLoginWindowAccess($0) }
            ))
            .disabled(!model.isRunning || model.loginWindowBusy)
        }

        Divider()

        // Plan 17 WK3: the energy check, read-only until the person clicks.
        Text(model.energy?.summary ?? L("menu.energy_unavailable", "Energy settings unavailable"))
        if model.energy?.wakeForNetworkOnAC == false {
            Button(model.energyBusy
                   ? L("menu.energy_turning_on", "Turning on…")
                   : L("menu.energy_allow_wake", "Allow waking from the network")) {
                model.enableWakeForNetwork()
            }
            .disabled(model.energyBusy)
        }

        Divider()

        // Plan 09-M6: Rust is the default; the Swift engine stays selectable
        // until 09-M7 deletes it.
        Toggle(L("menu.use_rust_engine", "Use Rust engine"), isOn: Binding(
            get: { model.useRustEngine },
            set: { model.useRustEngine = $0 }
        ))

        Toggle(L("menu.start_at_login", "Start when I sign in"), isOn: Binding(
            get: { delegate.loginItem.enabled },
            set: { delegate.loginItem.setEnabled($0) }
        ))
        Button(L("menu.setup", "Setup…")) { delegate.showOnboarding() }
        // Plan 14 D: the person can see and erase what is stored.
        Button(L("menu.what_oyna_stores", "What Oyna Stores…")) { delegate.showStoredData() }
        Button(L("menu.open_identity_folder", "Open Identity Folder")) {
            NSWorkspace.shared.activateFileViewerSelecting([HostIdentity.defaultDeviceDirectory()])
        }
        Button(L("menu.copy_diagnostics", "Copy Diagnostics…")) { delegate.copyDiagnostics() }

        Divider()

        Button(L("menu.quit", "Quit Oyna Host")) { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }
}
