import AppKit
import OynaHostKit
import SwiftUI

/// Settings: the rare choices (§4). Device name & role, startup, login window,
/// waking from the network, My Devices & Saved, help and about.
struct SettingsView: View {
    @ObservedObject var model: HostModel
    @ObservedObject var loginItem: LoginItem
    @ObservedObject var probe: PermissionProbe
    let onManageDevices: () -> Void
    let onStoredData: () -> Void
    let onReplayOnboarding: () -> Void
    let onGetToKnow: () -> Void
    let report: () -> String

    @State private var developer = DeveloperMode.isOn
    @State private var deviceNameDraft = ""
    @State private var nameStatus: String?
    @State private var nameIsError = false

    private var trimmedDraft: String {
        deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canSaveName: Bool {
        !trimmedDraft.isEmpty
            && trimmedDraft != model.deviceName
            && trimmedDraft.utf8.count <= 64
            && !trimmedDraft.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) })
    }

    var body: some View {
        Form {
            Section(L("settings.this_mac", "This Mac")) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Image(systemName: "laptopcomputer").foregroundStyle(Color.oynaAccent).accessibilityHidden(true)
                        TextField(L("settings.device_name", "Device name"), text: $deviceNameDraft)
                            .onChange(of: deviceNameDraft) { _ in nameStatus = nil }
                        Button(L("devices.save", "Save")) {
                            do {
                                try model.updateDeviceName(trimmedDraft)
                                nameIsError = false
                                nameStatus = L("settings.device_name_saved", "Saved")
                            } catch {
                                nameIsError = true
                                nameStatus = "\(error)"
                            }
                        }
                        .disabled(!canSaveName)
                    }
                    if let nameStatus {
                        Text(nameStatus)
                            .font(.caption)
                            .foregroundStyle(nameIsError ? Color.red : Color.secondary)
                    }
                }
                Picker(L("settings.role", "Role"), selection: $probe.role) {
                    Text(L("onboarding.role_host", "Share this screen")).tag(OynaRole.host)
                    Text(L("onboarding.role_viewer", "View other screens")).tag(OynaRole.viewer)
                    Text(L("onboarding.role_both", "Both")).tag(OynaRole.both)
                }
                Picker(L("settings.language", "Language"), selection: Binding(
                    get: { AppLanguage.current },
                    set: { AppLanguage.current = $0 }
                )) {
                    Text(L("language.system", "System default")).tag("")
                    Text("English").tag("en")
                    Text("O'zbekcha").tag("uz")
                    Text("Русский").tag("ru")
                    Text("Español").tag("es")
                }
            }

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
                Button(action: onManageDevices) { Label(L("settings.manage_devices", "My Devices & Saved…"), systemImage: "rectangle.on.rectangle") }
                Button(action: onStoredData) { Label(L("settings.stored_data", "What Oyna Stores…"), systemImage: "internaldrive") }
            }

            Section(L("settings.help", "Help")) {
                Button(action: onReplayOnboarding) { Label(L("settings.replay_onboarding", "Show the welcome tour again"), systemImage: "arrow.counterclockwise") }
                Button(action: onGetToKnow) { Label(L("settings.get_to_know", "Get to know Oyna…"), systemImage: "book") }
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
        .tint(Color.oynaAccent)
        .frame(width: 520, height: 560)
        .onAppear {
            deviceNameDraft = model.deviceName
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
            window.contentViewController = NSHostingController(rootView: view)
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
