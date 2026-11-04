import AppKit
import OynaHostKit
import SwiftUI

/// Settings: the rare choices (§4). Start with the Mac, the login window,
/// waking from the network, trusted devices, help and about.
struct SettingsView: View {
    @ObservedObject var model: HostModel
    @ObservedObject var loginItem: LoginItem
    let onTrustedDevices: () -> Void
    let onStoredData: () -> Void
    let onSetup: () -> Void
    let report: () -> String
    @State private var developer = DeveloperMode.isOn

    var body: some View {
        Form {
            Section {
                Toggle(L("settings.start_at_login", "Start Oyna when I sign in"), isOn: Binding(
                    get: { loginItem.enabled },
                    set: { loginItem.setEnabled($0) }
                ))
                VStack(alignment: .leading, spacing: 4) {
                    Toggle(L("settings.login_window", "Reachable at the login window"), isOn: Binding(
                        get: { model.loginWindowInstalled },
                        set: { model.setLoginWindowAccess($0) }
                    ))
                    .disabled(!model.isRunning || model.loginWindowBusy)
                    Text(model.loginWindowStatus
                         ?? L("settings.login_window_footer",
                              "So your devices can reach this Mac after a restart, before anyone signs in."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                wakeRow
            }

            Section {
                Button(L("settings.trusted_devices", "Trusted Devices…"), action: onTrustedDevices)
                Button(L("settings.stored_data", "What Oyna Stores…"), action: onStoredData)
                Button(L("settings.setup", "Set Up Sharing Again…"), action: onSetup)
            }

            Section(L("settings.help", "Help")) {
                ShareLink(item: report()) {
                    Text(L("settings.send_report", "Send a Report…"))
                }
            }

            Section(L("settings.about", "About")) {
                LabeledContent("Oyna", value: version)
                Toggle(L("settings.developer", "Show technical details"), isOn: $developer)
                    .onChange(of: developer) { DeveloperMode.isOn = $0 }
            }
        }
        .formStyle(.grouped)
        .frame(width: 460)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear {
            loginItem.refresh()
            model.refreshEnergy()
        }
    }

    @ViewBuilder
    private var wakeRow: some View {
        if model.energy?.wakeForNetworkOnAC == false {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(L("settings.wake", "Wake from your other devices"))
                    Text(L("settings.wake_footer", "This Mac sleeps deeply and can't be woken from the network yet."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button(model.energyBusy ? L("menu.energy_turning_on", "Turning on…") : L("settings.turn_on", "Turn On")) {
                    model.enableWakeForNetwork()
                }
                .disabled(model.energyBusy)
            }
        } else if model.energy != nil {
            LabeledContent(L("settings.wake", "Wake from your other devices"), value: L("settings.on", "On"))
        }
    }

    private var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        return short
    }
}

@MainActor
final class SettingsWindowController {
    static let shared = SettingsWindowController()
    private var window: NSWindow?

    func show(_ view: SettingsView) {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = L("settings.title", "Oyna Settings")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
