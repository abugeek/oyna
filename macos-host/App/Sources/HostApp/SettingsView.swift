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
    /// The login-window and wake switches go through the privileged helper,
    /// which only answers a copy of Oyna signed with an Apple certificate.
    private let signed = CallerCheck.thisProcessCanUsePrivilegedHelper
    private var unsignedNote: String {
        L("settings.needs_signed_build",
          "Needs a copy of Oyna signed with an Apple developer certificate. This copy is unsigned.")
    }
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
                        TextField(L("settings.device_name", "Device name"), text: $deviceNameDraft)
                            .onChange(of: deviceNameDraft) { _ in nameStatus = nil }
                        Button(L("devices.save", "Save")) {
                            do {
                                try model.updateDeviceName(trimmedDraft)
                                nameIsError = false
                                nameStatus = L("settings.device_name_saved", "Saved")
                            } catch {
                                nameIsError = true
                                print("settings: set device name failed: \(error)")
                                nameStatus = L("onboarding.name_failed", "Couldn't save that name. Try a shorter one with letters and numbers.")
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
                    .disabled(!signed || !model.isRunning || model.loginWindowBusy)
                    Text(!signed ? unsignedNote : model.loginWindowStatus
                         ?? L("settings.login_window_footer",
                              "So your devices can reach this Mac after a restart, before anyone signs in."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                wakeRow
            }

            Section {
                Button(L("settings.manage_devices", "My Devices & Saved…"), action: onManageDevices)
                Button(L("settings.stored_data", "What Oyna Stores…"), action: onStoredData)
            }

            Section(L("settings.help", "Help")) {
                Button(L("settings.replay_onboarding", "Show the welcome tour again"), action: onReplayOnboarding)
                Button(L("settings.get_to_know", "Get to know Oyna…"), action: onGetToKnow)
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
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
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
                    Text(signed
                         ? L("settings.wake_footer", "This Mac sleeps deeply and can't be woken from the network yet.")
                         : unsignedNote + " " + L("settings.wake_manual",
                                                  "You can turn on “Wake for network access” in System Settings > Battery or Energy."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer()
                Button(model.energyBusy ? L("menu.energy_turning_on", "Turning on…") : L("settings.turn_on", "Turn On")) {
                    model.enableWakeForNetwork()
                }
                .disabled(!signed || model.energyBusy)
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
