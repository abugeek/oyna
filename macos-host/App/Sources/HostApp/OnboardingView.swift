import AppKit
import OynaHostKit
import SwiftUI

/// Matches `docs/onboarding/steps.json` (`version: 1`).
enum OnboardingStep: String, CaseIterable {
    case welcome = "welcome"
    case name = "name"
    case role = "role"
    case connections = "connections"
    case permissions = "permissions"
    case pairFirst = "pair_first"
}

/// Six-step onboarding flow matching `docs/onboarding/steps.json` (task 28).
struct OnboardingView: View {
    @ObservedObject var probe: PermissionProbe
    @ObservedObject var loginItem: LoginItem
    @ObservedObject var model: HostModel
    var startStep: OnboardingStep?
    var onFindNearby: () -> Void
    var onDone: () -> Void

    @State private var step: OnboardingStep = .welcome
    @State private var deviceNameInput: String = ""
    @State private var nameError: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            switch step {
            case .welcome: welcomeView.transition(.opacity)
            case .name: nameView.transition(.opacity)
            case .role: roleView.transition(.opacity)
            case .connections: connectionsView.transition(.opacity)
            case .permissions: permissionsView.transition(.opacity)
            case .pairFirst: pairFirstView.transition(.opacity)
            }
        }
        .frame(width: 540)
        .onAppear {
            probe.refresh()
            probe.startPolling()
            loginItem.refresh()
            deviceNameInput = model.deviceName
            if let startStep {
                step = startStep
            } else if probe.hasOnboarded {
                step = .permissions
            } else {
                step = .welcome
            }
        }
        .onDisappear { probe.stopPolling() }
    }

    // MARK: - Step 1: welcome

    private var welcomeView: some View {
        VStack(spacing: 20) {
            OynaMark(size: 72)
                .padding(.top, 20)
            Text(L("onboarding.step.welcome", "Welcome to Oyna"))
                .font(.largeTitle.weight(.semibold))
            Text(L("onboarding.welcome_body",
                   "Oyna connects your screens, mouse, clipboard and files across all your devices."))
                .font(.title3)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Button(L("onboarding.continue", "Continue")) {
                go(to: .name)
            }
            .oynaProminentButton()
            .controlSize(.large)
            .keyboardShortcut(.defaultAction)
            .padding(.bottom, 16)
        }
        .padding(32)
    }

    // MARK: - Step 2: name

    private var trimmedName: String {
        deviceNameInput.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var isNameValid: Bool {
        !trimmedName.isEmpty
            && trimmedName.utf8.count <= 64
            && !trimmedName.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) })
    }

    private var nameView: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text(L("onboarding.step.name", "Name this device"))
                .font(.title2.weight(.semibold))
            Text(L("onboarding.name_body", "Other devices see this name when you connect or pair."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            TextField(L("onboarding.name_placeholder", "Mac name"), text: $deviceNameInput)
                .textFieldStyle(.roundedBorder)
                .onChange(of: deviceNameInput) { _ in nameError = nil }

            // Preview of how this Mac appears on another device.
            HStack(spacing: 12) {
                Image(systemName: "laptopcomputer")
                    .font(.title2)
                    .foregroundStyle(Color.oynaAccent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(trimmedName.isEmpty ? DeviceName.thisMac : trimmedName)
                        .font(.headline)
                    Text(L("onboarding.name_preview_platform", "Mac"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                OynaMark(size: 24)
            }
            .padding(14)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 14, style: .continuous))

            if let nameError {
                Text(nameError)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            HStack {
                Button(L("onboarding.back", "Back")) { go(to: .welcome) }
                    .oynaGlassButton()
                Spacer()
                Button(L("onboarding.continue", "Continue")) {
                    do {
                        try model.updateDeviceName(trimmedName)
                        nameError = nil
                        go(to: .role)
                    } catch {
                        nameError = "\(error)"
                    }
                }
                .oynaProminentButton()
                .keyboardShortcut(.defaultAction)
                .disabled(!isNameValid)
            }
            .controlSize(.large)
        }
        .padding(28)
    }

    // MARK: - Step 3: role

    private var roleView: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("onboarding.step.role", "What will you do here?"))
                .font(.title2.weight(.semibold))
            Text(L("onboarding.role_body", "You can change this anytime in Settings."))
                .foregroundStyle(.secondary)

            VStack(spacing: 10) {
                roleOption(
                    .host,
                    symbol: "display",
                    title: L("onboarding.role_host", "Share this screen"),
                    subtitle: L("onboarding.role_host_desc", "Let your other devices view and control this Mac.")
                )
                roleOption(
                    .viewer,
                    symbol: "rectangle.on.rectangle",
                    title: L("onboarding.role_viewer", "View other screens"),
                    subtitle: L("onboarding.role_viewer_desc", "Open your other computers from this Mac.")
                )
                roleOption(
                    .both,
                    symbol: "arrow.left.arrow.right.circle",
                    title: L("onboarding.role_both", "Both"),
                    subtitle: L("onboarding.role_both_desc", "Share this Mac and open your other devices.")
                )
            }

            HStack {
                Button(L("onboarding.back", "Back")) { go(to: .name) }
                    .oynaGlassButton()
                Spacer()
                Button(L("onboarding.continue", "Continue")) { go(to: .connections) }
                    .oynaProminentButton()
                    .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        .padding(28)
    }

    private func roleOption(_ role: OynaRole, symbol: String, title: String, subtitle: String) -> some View {
        let selected = probe.role == role
        return Button {
            probe.role = role
        } label: {
            HStack(spacing: 12) {
                Image(systemName: symbol)
                    .font(.title3)
                    .frame(width: 28)
                    .foregroundStyle(selected ? Color.oynaAccent : .secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.headline)
                    Text(subtitle).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(selected ? Color.oynaAccent : .secondary)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(selected ? Color.oynaAccent : Color.clear, lineWidth: 1.5)
            }
        }
        .buttonStyle(.plain)
    }

    // MARK: - Step 4: connections

    private var connectionsView: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("onboarding.step.connections", "Three ways to connect"))
                .font(.title2.weight(.semibold))
            Text(L("onboarding.connections_body", "Choose how much each device shares when you pair."))
                .foregroundStyle(.secondary)

            VStack(spacing: 10) {
                connectionCard(
                    symbol: "clock",
                    title: L("onboarding.conn_once_title", "Just This Once"),
                    description: L("onboarding.conn_once_desc", "A quick visit. Nothing is saved.")
                )
                connectionCard(
                    symbol: "bookmark",
                    title: L("onboarding.conn_saved_title", "Saved"),
                    description: L("onboarding.conn_saved_desc", "A device you use often, like a work PC or a friend's laptop.")
                )
                connectionCard(
                    symbol: "person.2.crop.square.stack",
                    title: L("onboarding.conn_mine_title", "My Devices"),
                    description: L("onboarding.conn_mine_desc", "Only your own devices. They share clipboard, files and more.")
                )
            }

            HStack {
                Button(L("onboarding.back", "Back")) { go(to: .role) }
                    .oynaGlassButton()
                Spacer()
                Button(L("onboarding.continue", "Continue")) { go(to: .permissions) }
                    .oynaProminentButton()
                    .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        .padding(28)
    }

    private func connectionCard(symbol: String, title: String, description: String) -> some View {
        HStack(spacing: 12) {
            Image(systemName: symbol)
                .font(.title3)
                .frame(width: 28)
                .foregroundStyle(Color.oynaAccent)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                Text(description)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
        }
        .padding(12)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    // MARK: - Step 5: permissions

    private var permissionsView: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(L("onboarding.step.permissions", "Let your devices open this Mac"))
                .font(.title2.weight(.semibold))
            Text(probe.role.needsHostPermissions
                 ? L("onboarding.permissions_body",
                     "macOS asks you to allow two things. Oyna uses them only while one of your devices has this Mac open.")
                 : L("onboarding.permissions_viewer_body",
                     "Allow Local Network access when macOS asks so Oyna can find your nearby devices."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            if probe.role.needsHostPermissions {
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
            }

            HStack(alignment: .top, spacing: 12) {
                Image(systemName: "wifi")
                    .font(.title3)
                    .foregroundStyle(Color.oynaAccent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(L("onboarding.local_network", "Local Network")).font(.headline)
                    Text(L("onboarding.local_network_reason", "Finds and connects to devices on your Wi-Fi."))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Spacer()
            }

            if probe.role.needsHostPermissions && probe.requested && !probe.state.isReady {
                notListedHelp
            }

            if probe.role.needsHostPermissions {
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
            }

            if probe.role.needsHostPermissions && !probe.state.isReady {
                Text(L("onboarding.permissions_later",
                       "Missing permissions won't block setup — you can grant them later from the banner on the Devices screen."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack {
                Button(L("onboarding.back", "Back")) { go(to: .connections) }
                    .oynaGlassButton()
                Spacer()
                Button(L("onboarding.continue", "Continue")) { go(to: .pairFirst) }
                    .oynaProminentButton()
                    .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        .padding(28)
    }

    // MARK: - Step 6: pair_first (skippable)

    private var pairFirstView: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text(L("onboarding.step.pair_first", "Pair your first device"))
                .font(.title2.weight(.semibold))
            Text(L("onboarding.pair_first_body",
                   "Open Oyna on another device on the same Wi-Fi, then choose it from Nearby or show this Mac's pairing code."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            VStack(alignment: .leading, spacing: 10) {
                Button {
                    finishOnboarding()
                    onFindNearby()
                } label: {
                    Label(L("onboarding.find_nearby", "Find nearby devices"), systemImage: "magnifyingglass")
                        .frame(maxWidth: .infinity)
                }
                .oynaProminentButton()
                .controlSize(.large)

                if probe.role.needsHostPermissions && probe.state.isReady {
                    Button {
                        finishOnboarding()
                        if !model.isRunning { model.start() }
                        model.pairDevice()
                    } label: {
                        Label(L("onboarding.show_pairing_code", "Show this Mac's pairing code / QR"), systemImage: "qrcode")
                            .frame(maxWidth: .infinity)
                    }
                    .oynaGlassButton()
                    .controlSize(.large)
                }
            }

            HStack {
                Button(L("onboarding.back", "Back")) { go(to: .permissions) }
                    .oynaGlassButton()
                Spacer()
                Button(L("onboarding.skip", "Skip for now")) {
                    finishOnboarding()
                }
                .oynaGlassButton()
            }
            .controlSize(.large)
        }
        .padding(28)
    }

    private func go(to next: OnboardingStep) {
        withAnimation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion)) {
            step = next
        }
    }

    private func finishOnboarding() {
        probe.hasOnboarded = true
        probe.onboardingVersionDone = PermissionProbe.currentOnboardingVersion
        probe.stopPolling()
        onDone()
    }

    /// Offered when Oyna is not a row in System Settings: the app's own icon,
    /// which can be dragged straight into the list, and the two jumps.
    private var notListedHelp: some View {
        HStack(alignment: .center, spacing: 12) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: Bundle.main.bundlePath))
                .resizable()
                .frame(width: 40, height: 40)
                .onDrag { NSItemProvider(object: Bundle.main.bundleURL as NSURL) }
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

/// "Get to know Oyna" page opened from Settings -> Help (task 28 §4.3).
struct GetToKnowView: View {
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack(spacing: 12) {
                    OynaMark(size: 36)
                    Text(L("help.get_to_know_title", "Get to know Oyna"))
                        .font(.title2.weight(.semibold))
                }

                section(
                    title: L("onboarding.step.connections", "Three ways to connect"),
                    body: L("help.connections_body",
                            "Just This Once connects for one visit without saving anything. Saved remembers a single pair with per-device Clipboard, Files, and Ask-each-time switches. My Devices connects your own devices so they recognize each other across your group.")
                )
                section(
                    title: L("help.drop_title", "Sending files (Drop)"),
                    body: L("help.drop_body",
                            "Drag and drop files onto any open device window, or choose Send Files from the menu. Received files are saved to Downloads/Oyna.")
                )
                section(
                    title: L("help.privacy_title", "Private & peer-to-peer"),
                    body: L("help.privacy_body",
                            "Connections go directly between your devices with end-to-end TLS encryption. Oyna collects no telemetry and sends no screen or input data to any server.")
                )
            }
            .padding(24)
        }
        .frame(width: 500, height: 380)
    }

    private func section(title: String, body: String) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.headline)
            Text(body)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

@MainActor
final class GetToKnowWindowController {
    static let shared = GetToKnowWindowController()
    private var window: NSWindow?

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: GetToKnowView()))
        window.title = L("help.get_to_know_title", "Get to know Oyna")
        window.styleMask = [.titled, .closable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
