import AppKit
import OynaHostKit
import SwiftUI

/// Settings: the rare choices, in the same groups on every platform (§4).
struct SettingsView: View {
    @ObservedObject var model: HostModel
    @ObservedObject var loginItem: LoginItem
    @ObservedObject var probe: PermissionProbe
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
    @State private var showsStored = false
    @State private var forgetProblem: String?
    @AppStorage(SessionSound.key) private var sound = true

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
            Section(L("settings.general", "General")) {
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

            Section(L("settings.in_session", "In a session")) {
                Toggle(L("settings.sound", "Play the other device's sound on this Mac"), isOn: $sound)
            }

            Section(L("settings.startup", "Startup")) {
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

            Section(L("settings.privacy", "Privacy")) {
                OpensRow(title: L("settings.stored_data", "What Oyna stores")) { showsStored = true }
                Button(L("stored.forget_button", "Forget Everything…"), role: .destructive) {
                    forgetProblem = ForgetEverything.ask()
                }
                .buttonStyle(.plain)
                .foregroundStyle(.red)
                if let forgetProblem {
                    Text(forgetProblem).font(.caption).foregroundStyle(.red)
                }
            }

            Section(L("settings.help", "Help")) {
                OpensRow(title: L("settings.get_to_know", "Get to know Oyna"), action: onGetToKnow)
                OpensRow(title: L("settings.replay_onboarding", "Show the welcome tour again"), action: onReplayOnboarding)
                ShareLink(item: report()) {
                    Text(L("settings.send_report", "Send a Report…"))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }

            Section(L("settings.about", "About")) {
                LabeledContent(L("settings.version", "Version"), value: version)
                Toggle(L("settings.developer", "Show technical details"), isOn: $developer)
                    .onChange(of: developer) { DeveloperMode.isOn = $0 }
            }
        }
        .formStyle(.grouped)
        .tint(Color.oynaAccent)
        .sheet(isPresented: $showsStored) { StoredDataView() }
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
