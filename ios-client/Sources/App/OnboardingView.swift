import OynaStreamCore
import SwiftUI
import UIKit

/// Native SwiftUI onboarding flow driven by `steps.json` for iOS/iPadOS
/// (`welcome`, `name`, `permissions`, `pair_first` — skipping `role`).
struct OnboardingView: View {
    @Bindable var session: ClientSession
    @Bindable var store: OnboardingStore
    var onOpenByAddress: () -> Void = {}
    /// Opens the camera to scan the code another device shows.
    var onScan: () -> Void = {}

    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var stepIndex = 0
    @State private var deviceNameDraft = ""
    @State private var nameError: String?
    @State private var localNetworkTriggered = false
    @State private var showsLookingHelp = false

    private var steps: [OnboardingStepSpec] { store.iosSteps }

    private var currentStep: OnboardingStepSpec {
        guard !steps.isEmpty else {
            return OnboardingStepSpec(id: "welcome", platforms: ["*"], required: nil, per_platform: nil, skippable: nil)
        }
        return steps[min(max(stepIndex, 0), steps.count - 1)]
    }

    private var isPadLayout: Bool {
        sizeClass == .regular && !typeSize.isAccessibilitySize
    }

    var body: some View {
        Group {
            if isPadLayout {
                HStack(spacing: 0) {
                    VStack(alignment: .leading, spacing: 24) {
                        ScrollView { stepHeader }
                        Spacer(minLength: 0)
                        stepProgress
                    }
                    .padding(36)
                    .frame(maxWidth: 360, maxHeight: .infinity, alignment: .topLeading)
                    .background(Color.oynaSurface)

                    Divider()

                    VStack(spacing: 24) {
                        ScrollView {
                            stepContent
                                .padding(36)
                                .frame(maxWidth: 560, alignment: .leading)
                        }
                        .id(currentStep.id)
                        Divider()
                        navigationFooter
                            .padding(.horizontal, 36)
                            .padding(.bottom, 24)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                VStack(spacing: 0) {
                    stepProgress
                        .padding(.horizontal, 24)
                        .padding(.top, 16)
                    ScrollView {
                        VStack(alignment: .leading, spacing: 24) {
                            stepHeader
                            stepContent
                        }
                        .padding(24)
                    }
                    .id(currentStep.id)
                    .scrollDismissesKeyboard(.interactively)
                    Divider()
                    navigationFooter
                        .padding(.horizontal, 24)
                        .padding(.vertical, 16)
                }
            }
        }
        .tint(Color.oynaAccent)
        .interactiveDismissDisabled()
        .onAppear {
            deviceNameDraft = session.myDeviceName
            session.discovery.start()
        }
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: stepIndex)
    }

    private var stepProgress: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 5) {
                ForEach(steps.indices, id: \.self) { index in
                    Capsule().fill(index <= stepIndex ? Color.oynaAccent : Color.secondary.opacity(0.18))
                        .frame(height: 4)
                }
            }
            .accessibilityHidden(true)
            Text("Step \(stepIndex + 1) of \(max(steps.count, 1))")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var stepHeader: some View {
        VStack(alignment: .leading, spacing: 14) {
            if currentStep.id == "welcome" {
                OynaMarkView(size: isPadLayout ? 84 : 64)
            } else {
                Image(systemName: stepIcon)
                    .font(.system(size: 32, weight: .medium))
                    .symbolRenderingMode(.hierarchical)
                    .foregroundStyle(Color.oynaAccent)
                    .frame(width: 60, height: 60)
                    .background(Color.oynaAccent.opacity(0.1), in: .rect(cornerRadius: 18))
                    .accessibilityHidden(true)
            }
            Text(stepTitle(for: currentStep.id))
                .font(OynaFont.largeTitle)
                .accessibilityAddTraits(.isHeader)
            Text(stepSubtitle(for: currentStep.id))
                .font(.body)
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var stepContent: some View {
        switch currentStep.id {
        case "welcome":
            welcomeStep
        case "name":
            nameStep
        case "connections":
            connectionsStep
        case "permissions":
            permissionsStep
        case "pair_first":
            pairFirstStep
        default:
            welcomeStep
        }
    }

    private var stepIcon: String {
        switch currentStep.id {
        case "name": UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone"
        case "connections": "rectangle.connected.to.line.below"
        case "permissions": "lock.shield"
        default: "rectangle.on.rectangle"
        }
    }

    private var welcomeStep: some View {
        VStack(alignment: .leading, spacing: 16) {
            featureRow(icon: "rectangle.on.rectangle",
                       title: "See and control your screens",
                       detail: "Open your Mac, Windows PC, or Linux desktop right from here.")
            featureRow(icon: "doc.on.clipboard",
                       title: "Share clipboard and files",
                       detail: "Move text and files directly between your own devices.")
            featureRow(icon: "lock.shield",
                       title: "Private, device to device",
                       detail: "No accounts, no cloud servers, and no data collection.")
        }
    }

    private var nameStep: some View {
        VStack(alignment: .leading, spacing: 20) {
            VStack(alignment: .leading, spacing: 8) {
                Text("Device name")
                    .font(.headline)
                TextField("Device name", text: $deviceNameDraft)
                    .textFieldStyle(.roundedBorder)
                    .textInputAutocapitalization(.words)
                    .autocorrectionDisabled()
                    .submitLabel(.continue)
                    .onSubmit { advance() }
                    .accessibilityIdentifier("onboardingDeviceNameField")
                    .onChange(of: deviceNameDraft) { nameError = nil }

                if let nameError {
                    Text(nameError)
                        .font(.footnote)
                        .foregroundStyle(.red)
                }
            }

            VStack(alignment: .leading, spacing: 8) {
                Text("Preview on other devices")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                HStack(spacing: 14) {
                    Image(systemName: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                        .font(.title2)
                        .foregroundStyle(Color.oynaAccent)
                        .frame(width: 40, height: 40)
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .background(Color.oynaAccent.opacity(0.12), in: .rect(cornerRadius: 10))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(previewName)
                            .font(.headline)
                        Text(UIDevice.current.userInterfaceIdiom == .pad ? "iPadOS" : "iOS")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    OynaMarkView(size: 20)
                }
                .padding(14)
                .background(Color.oynaSurface, in: .rect(cornerRadius: OynaRadius.panel))
            }
        }
    }

    private var previewName: String {
        let trimmed = deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? CoreDevice.defaultDeviceName() : trimmed
    }

    private var connectionsStep: some View {
        VStack(alignment: .leading, spacing: 14) {
            connectionCard(
                icon: "clock",
                title: "Just This Once",
                description: "A quick visit. Nothing is saved."
            )
            connectionCard(
                icon: "laptopcomputer",
                title: "Saved",
                description: "A device you use often, like a work PC or a friend's laptop."
            )
            connectionCard(
                icon: "person.2.badge.key",
                title: "My Devices",
                description: "Only your own devices. They share clipboard, files and more."
            )
        }
    }

    private var permissionsStep: some View {
        VStack(alignment: .leading, spacing: 14) {
            permissionCard(
                icon: "wifi",
                title: "Local Network",
                reason: "Find and connect to your devices on the same Wi-Fi.",
                granted: session.discovery.localNetworkPermission == .granted,
                denied: session.discovery.localNetworkPermission == .denied,
                // "Open Settings" only once iOS has really said no; while its
                // own prompt is up, or after a yes, the button stays "Allow".
                buttonTitle: session.discovery.localNetworkPermission == .denied ? "Open Settings" : "Allow"
            ) {
                if session.discovery.localNetworkPermission == .denied {
                    openAppSettings()
                } else {
                    localNetworkTriggered = true
                    session.discovery.stop()
                    session.discovery.start()
                }
            }
        }
    }

    private var pairFirstStep: some View {
        VStack(alignment: .leading, spacing: 16) {
            if session.discovery.localNetworkPermission == .denied {
                Label("Allow Local Network access in Settings to find nearby devices.", systemImage: "wifi.slash")
                Button("Open Settings", action: openAppSettings)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
            } else if session.discovery.hosts.isEmpty {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 10) {
                        ProgressView()
                        Text("Looking for nearby devices…")
                            .foregroundStyle(.secondary)
                    }
                    // After 15 s with nothing, say what usually fixes it.
                    if showsLookingHelp {
                        Text("Make sure Oyna is open on the other device and both are on the same Wi-Fi.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.oynaSurface, in: .rect(cornerRadius: OynaRadius.panel))
                .task {
                    try? await Task.sleep(for: .seconds(15))
                    guard !Task.isCancelled else { return }
                    withAnimation { showsLookingHelp = true }
                }
            } else {
                Text("Nearby")
                    .font(.headline)
                ForEach(session.discovery.hosts) { host in
                    Button {
                        store.completeOnboarding()
                        session.selectDiscovered(host)
                        if host.paired {
                            session.profileName = host.displayName
                            session.connect()
                        } else {
                            session.pair()
                        }
                    } label: {
                        HStack(spacing: 12) {
                            Image(systemName: host.advertisement.isLoginWindow ? "lock.display" : "desktopcomputer")
                                .font(.title3)
                                .foregroundStyle(Color.oynaAccent)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(host.displayName)
                                    .font(.headline)
                                    .foregroundStyle(.primary)
                                Text(host.detail)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(host.paired ? "Open" : "Pair")
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(Color.oynaAccent)
                        }
                        .padding(14)
                        .background(Color.oynaSurface, in: .rect(cornerRadius: OynaRadius.panel))
                    }
                    .buttonStyle(.plain)
                }
            }

            // Phones and tablets usually add a computer by scanning the code
            // it shows. Typing an address is a developer tool, as on Devices.
            if ScanSheet.isAvailable {
                Button {
                    store.completeOnboarding()
                    onScan()
                } label: {
                    Label("Scan the code on the other device", systemImage: "qrcode.viewfinder")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
            }
            if DeveloperMode.isOn {
                Button {
                    store.completeOnboarding()
                    onOpenByAddress()
                } label: {
                    Label("Open by address", systemImage: "network")
                }
                .buttonStyle(.bordered)
            }
        }
    }

    @ViewBuilder
    private var navigationFooter: some View {
        if stepIndex == 0 && !isPadLayout {
            Button(action: advance) {
                Text("Continue").frame(maxWidth: .infinity, minHeight: 26)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            .accessibilityIdentifier("onboardingContinueButton")
        } else {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 12) {
                    backButton
                    Spacer(minLength: 8)
                    stepAction
                }
                VStack(spacing: 8) {
                    stepAction
                    backButton
                }
                .buttonSizing(.flexible)
            }
            .controlSize(.large)
        }
    }

    @ViewBuilder
    private var backButton: some View {
        if stepIndex > 0 {
            Button("Back") { stepIndex -= 1 }
                .buttonStyle(.bordered)
        }
    }

    @ViewBuilder
    private var stepAction: some View {
        if currentStep.isSkippable && stepIndex == steps.count - 1 {
            Button("Skip for now") { store.completeOnboarding() }
                .buttonStyle(.bordered)
                .accessibilityIdentifier("onboardingSkipButton")
        } else {
            Button(stepIndex == steps.count - 1 ? "Done" : "Continue", action: advance)
                .buttonStyle(.borderedProminent)
                .disabled(currentStep.id == "name" && deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .accessibilityIdentifier("onboardingContinueButton")
        }
    }

    private func advance() {
        if currentStep.id == "name" {
            let trimmed = deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                nameError = String(localized: "Enter a name for this device.")
                return
            }
            do {
                try session.setDeviceName(trimmed)
                nameError = nil
            } catch {
                nameError = String(localized: "That name couldn't be saved. Try a shorter name without special characters.")
                return
            }
        }
        if stepIndex + 1 < steps.count {
            stepIndex += 1
        } else {
            store.completeOnboarding()
        }
    }

    private func openAppSettings() {
        guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
        openURL(url)
    }

    private func stepTitle(for id: String) -> LocalizedStringKey {
        switch id {
        case "welcome": return "Welcome to Oyna"
        case "name": return "Name this device"
        case "connections": return "Three ways to connect"
        case "permissions": return "Permissions"
        case "pair_first": return "Pair your first device"
        default: return "Welcome to Oyna"
        }
    }

    private func stepSubtitle(for id: String) -> LocalizedStringKey {
        switch id {
        case "welcome":
            return "Oyna connects your screens, mouse, clipboard and files across all your devices."
        case "name":
            return "Choose the name your other devices see when you connect."
        case "connections":
            return "Pick the level of access that fits each device."
        case "permissions":
            return "Allow this so Oyna can find your devices on the same Wi-Fi."
        case "pair_first":
            return "Open Oyna on another device on the same Wi-Fi, or skip and pair anytime later."
        default:
            return ""
        }
    }

    private func featureRow(icon: String, title: LocalizedStringKey, detail: LocalizedStringKey) -> some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: icon)
                .font(.title2)
                .foregroundStyle(Color.oynaAccent)
                .frame(width: 36, height: 36)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .background(Color.oynaAccent.opacity(0.12), in: .rect(cornerRadius: 10))
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.headline)
                Text(detail).font(.subheadline).foregroundStyle(.secondary)
            }
        }
    }

    private func connectionCard(icon: String, title: LocalizedStringKey, description: LocalizedStringKey) -> some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: icon)
                .font(.title2)
                .foregroundStyle(Color.oynaAccent)
                .frame(width: 40, height: 40)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .background(Color.oynaAccent.opacity(0.12), in: .rect(cornerRadius: 10))
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.headline)
                Text(description).font(.subheadline).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
        }
        .padding(14)
        .background(Color.oynaSurface, in: .rect(cornerRadius: OynaRadius.panel))
    }

    private func permissionCard(
        icon: String,
        title: LocalizedStringKey,
        reason: LocalizedStringKey,
        granted: Bool,
        denied: Bool,
        buttonTitle: LocalizedStringKey,
        action: @escaping () -> Void
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 14) {
                Image(systemName: icon)
                    .font(.title2)
                    .foregroundStyle(Color.oynaAccent)
                    .frame(width: 40, height: 40)
                    .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                    .background(Color.oynaAccent.opacity(0.12), in: .rect(cornerRadius: 10))
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text(title)
                            .font(.headline)
                            .fixedSize(horizontal: false, vertical: true)
                        if granted {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(.green)
                        } else if denied {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(.orange)
                        }
                    }
                    Text(reason)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            HStack {
                Spacer(minLength: 0)
                if granted {
                    Text("Allowed")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.green)
                } else {
                    Button(buttonTitle, action: action)
                        .buttonStyle(.bordered)
                        .controlSize(.large)
                }
            }
        }
        .padding(14)
        .background(Color.oynaSurface, in: .rect(cornerRadius: OynaRadius.panel))
    }
}

/// Deep-dive guide shown from Settings -> Help -> "Get to know Oyna" (Task 28 §4.3).
struct GetToKnowOynaView: View {
    var body: some View {
        List {
            Section("Three ways to connect") {
                guideRow(
                    icon: "clock",
                    title: "Just This Once",
                    body: "A quick visit. Nothing is saved on either device, and the next visit asks for a new code."
                )
                guideRow(
                    icon: "laptopcomputer",
                    title: "Saved",
                    body: "Remembered one-to-one, such as a friend's laptop or a work PC. By default it asks before connecting, and clipboard and file sharing stay off unless you switch them on."
                )
                guideRow(
                    icon: "person.2.badge.key",
                    title: "My Devices",
                    body: "Only your own devices. Both sides unlock to add one, they introduce each other automatically, and they share clipboard, files, and continuity features."
                )
            }

            Section("Features") {
                guideRow(
                    icon: "doc.on.clipboard",
                    title: "Clipboard",
                    body: "Send text to another device or fetch its clipboard when you ask."
                )
                guideRow(
                    icon: "tray.and.arrow.down",
                    title: "Drop",
                    body: "Send files directly over your encrypted connection without cloud uploads."
                )
            }

            Section("Privacy") {
                guideRow(
                    icon: "lock.shield",
                    title: "Peer-to-peer only",
                    body: "Oyna never routes your screens, files, or keys through Oyna servers and collects no analytics."
                )
            }
        }
        .navigationTitle("Get to know Oyna")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func guideRow(icon: String, title: LocalizedStringKey, body: LocalizedStringKey) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: icon)
                .foregroundStyle(Color.oynaAccent)
                .frame(width: 36, height: 36)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .background(Color.oynaAccent.opacity(0.1), in: .rect(cornerRadius: 10))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.headline)
                Text(body).font(.subheadline).foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 4)
    }
}

/// One-card "New in Oyna" sheet shown after updates that cross a `whats_new` milestone.
struct WhatsNewCardView: View {
    let entry: WhatsNewEntry
    let onDismiss: () -> Void

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                if entry.id == "drop" {
                    Image(systemName: "folder.badge.plus")
                        .font(.system(size: 52))
                        .foregroundStyle(Color.oynaAccent)
                        .accessibilityHidden(true)
                } else {
                    OynaMarkView(size: 52)
                }
                Text("New in Oyna")
                    .font(OynaFont.title2)
                    .accessibilityAddTraits(.isHeader)
                Text(whatsNewBody(for: entry.id))
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                Button("Continue", action: onDismiss)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
            }
            .frame(maxWidth: .infinity)
            .padding(28)
        }
        .defaultScrollAnchor(.center, for: .alignment)
        .tint(Color.oynaAccent)
        .presentationDetents([.medium, .large])
    }

    private func whatsNewBody(for id: String) -> LocalizedStringKey {
        switch id {
        case "drop":
            return "Send files directly between your devices with Drop."
        default:
            return "Oyna has been updated with new improvements."
        }
    }
}
