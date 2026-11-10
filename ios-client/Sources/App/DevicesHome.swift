import OynaStreamCore
import SwiftUI
import UIKit

/// The home of the app (§4): Devices and This device. The tab bar on iPhone
/// becomes a glass sidebar on iPad; Settings is a sheet, not a place.
struct DevicesHome: View {
    @Bindable var session: ClientSession

    var body: some View {
        TabView {
            Tab("Devices", systemImage: "rectangle.on.rectangle") {
                NavigationStack { DevicesPage(session: session) }
            }
            Tab(UIDevice.current.userInterfaceIdiom == .pad ? "This iPad" : "This iPhone",
                systemImage: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone") {
                NavigationStack { ThisDevicePage() }
            }
        }
        .tabViewStyle(.sidebarAdaptable)
        .tabBarMinimizeBehavior(.onScrollDown)
    }
}

/// One card on the Devices page.
struct DeviceCardModel: Identifiable {
    enum Kind {
        case saved(SavedHost)
        case trustedNearby(DiscoveredHost)
        case nearby(DiscoveredHost)
    }

    let id: String
    let name: String
    let kind: Kind
    let isNearby: Bool
    let isLoginWindow: Bool

    var isKnown: Bool {
        if case .nearby = kind { return false }
        return true
    }

    var statusLine: LocalizedStringKey {
        if isLoginWindow { return "At the login window" }
        switch kind {
        case .nearby: return "Nearby · Tap to add"
        case .saved, .trustedNearby: return isNearby ? "Ready" : "Not seen nearby"
        }
    }
}

struct DevicesPage: View {
    @Bindable var session: ClientSession
    @State private var showsSettings = false
    @State private var showsAddress = false
    @State private var openingID: String?
    @State private var bloomID: String?
    @Environment(\.horizontalSizeClass) private var sizeClass

    private var cards: [DeviceCardModel] {
        let nearby = session.discovery.hosts
        var result: [DeviceCardModel] = []
        var usedDiscovery = Set<String>()
        for host in session.library.hosts {
            let match = nearby.first {
                $0.serviceName == host.settings.serviceName || $0.resolvedName == host.name
            }
            if let match { usedDiscovery.insert(match.id) }
            result.append(DeviceCardModel(id: host.id.uuidString, name: host.name, kind: .saved(host),
                                          isNearby: match != nil,
                                          isLoginWindow: match?.advertisement.isLoginWindow ?? false))
        }
        for host in nearby where !usedDiscovery.contains(host.id) {
            result.append(DeviceCardModel(id: host.id, name: host.displayName,
                                          kind: host.paired ? .trustedNearby(host) : .nearby(host),
                                          isNearby: true, isLoginWindow: host.advertisement.isLoginWindow))
        }
        return result
    }

    private var columns: [GridItem] {
        [GridItem(.adaptive(minimum: sizeClass == .regular ? 240 : 160), spacing: 16)]
    }

    var body: some View {
        let all = cards
        Group {
            if all.isEmpty {
                EmptyDevicesView(status: session.discovery.status)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 24) {
                        section("Your devices", all.filter(\.isKnown))
                        section("Nearby", all.filter { !$0.isKnown })
                    }
                    .padding()
                }
            }
        }
        .navigationTitle("Devices")
        .toolbar {
            if DeveloperMode.isOn {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Open by address", systemImage: "network") { showsAddress = true }
                }
            }
            ToolbarItem(placement: .primaryAction) {
                Button("Settings", systemImage: "gearshape") { showsSettings = true }
            }
        }
        .sheet(isPresented: $showsSettings) { SettingsSheet(session: session) }
        .sheet(isPresented: $showsAddress) { AddressSheet(session: session) }
        .onChange(of: session.isConnecting) { if !session.isConnecting { openingID = nil } }
        .onChange(of: session.pairedCount) { bloomID = openingID }
    }

    @ViewBuilder
    private func section(_ title: LocalizedStringKey, _ cards: [DeviceCardModel]) -> some View {
        if !cards.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Text(title).font(.headline).foregroundStyle(.secondary)
                LazyVGrid(columns: columns, spacing: 16) {
                    ForEach(cards) { card in
                        DeviceCardView(card: card, opening: openingID == card.id && session.isConnecting,
                                       bloom: bloomID == card.id ? session.pairedCount : 0) {
                            open(card)
                        }
                        .contextMenu {
                            Button(card.isKnown ? "Open" : "Add", systemImage: "play.rectangle") { open(card) }
                            if case .saved(let host) = card.kind {
                                Button("Remove from This List", systemImage: "trash", role: .destructive) {
                                    session.forgetHost(host)
                                }
                            }
                        } preview: {
                            DeviceCardView(card: card, opening: false, bloom: 0) {}
                                .frame(width: 300)
                        }
                    }
                }
            }
        }
    }

    /// One primary action per card: open a known device, add a nearby one.
    private func open(_ card: DeviceCardModel) {
        guard !session.isConnecting else { return }
        openingID = card.id
        switch card.kind {
        case .saved(let host):
            session.selectHost(host)
            session.connect()
        case .trustedNearby(let host):
            session.selectDiscovered(host)
            session.profileName = host.displayName
            session.connect()
        case .nearby(let host):
            session.selectDiscovered(host)
            session.pair()
        }
    }
}

/// A device: picture area with a glass label plate. Tap opens it.
struct DeviceCardView: View {
    let card: DeviceCardModel
    let opening: Bool
    /// Changes when this card's device was just added; 0 means no Bloom.
    let bloom: Int
    let action: () -> Void
    @State private var pressed = false
    @State private var bloomScale: CGFloat = 1
    @State private var bloomRing: Double = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: action) {
            ZStack(alignment: .bottomLeading) {
                LinearGradient(colors: [Color.oynaAccent.opacity(card.isKnown ? 0.55 : 0.18),
                                        Color.oynaAccent.opacity(card.isKnown ? 0.2 : 0.06)],
                               startPoint: .topLeading, endPoint: .bottomTrailing)
                    .overlay(alignment: .center) {
                        ZStack {
                            Image(systemName: card.isLoginWindow ? "lock.display" : "desktopcomputer")
                                .font(.system(size: 40, weight: .light))
                                .foregroundStyle(.white.opacity(0.85))
                            if opening {
                                ProgressView()
                                    .padding(14)
                                    .glassEffect(.regular, in: .circle)
                            }
                        }
                        .offset(y: -16)
                    }
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text(card.name).font(.headline).lineLimit(1)
                        Spacer(minLength: 0)
                        if !card.isKnown {
                            Text("Nearby")
                                .font(.caption2.weight(.semibold))
                                .padding(.horizontal, 7).padding(.vertical, 3)
                                .background(.secondary.opacity(0.2), in: .capsule)
                        }
                    }
                    Text(opening ? "Opening…" : card.statusLine)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .frame(maxWidth: .infinity, alignment: .leading)
                .glassEffect(.regular, in: .rect(cornerRadius: 12))
                .padding(8)
            }
            .aspectRatio(16 / 11, contentMode: .fit)
            .clipShape(.rect(cornerRadius: 20))
            .overlay {
                RoundedRectangle(cornerRadius: 20)
                    .strokeBorder(card.isKnown ? Color.primary.opacity(0.06) : Color.secondary.opacity(0.5),
                                  style: StrokeStyle(lineWidth: 1, dash: card.isKnown ? [] : [5, 4]))
            }
            .overlay {
                RoundedRectangle(cornerRadius: 20)
                    .strokeBorder(Color.oynaAccent, lineWidth: 3)
                    .opacity(bloomRing)
            }
            .opacity(card.isKnown && !card.isNearby ? 0.7 : 1)
        }
        .scaleEffect(bloomScale)
        .onChange(of: bloom) { playBloom() }
        .buttonStyle(CardPressStyle(reduceMotion: reduceMotion))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(card.isKnown ? Text(card.name) : Text("\(card.name), Nearby"))
        .accessibilityValue(Text(card.statusLine))
        .accessibilityHint(card.isKnown ? Text("Opens this device") : Text("Adds this device after you compare a code"))
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier(card.isKnown ? "connectButton" : "nearbyDevice")
    }

    /// F2 step 3: the card blooms as the device becomes one of yours.
    private func playBloom() {
        guard bloom > 0 else { return }
        bloomRing = 1
        if !reduceMotion { bloomScale = 0.9 }
        withAnimation(OynaMotion.pick(OynaMotion.bloom, reduceMotion: reduceMotion)) { bloomScale = 1 }
        withAnimation(.easeOut(duration: reduceMotion ? 0.15 : 0.9)) { bloomRing = 0 }
    }
}

/// The press morph: the card dips under the finger with the Snap spring.
struct CardPressStyle: ButtonStyle {
    let reduceMotion: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.96 : 1)
            .animation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion), value: configuration.isPressed)
            .sensoryFeedback(.selection, trigger: configuration.isPressed)
    }
}

/// No devices yet: say what to do and keep watching (F1 step 2).
struct EmptyDevicesView: View {
    let status: String

    var body: some View {
        ContentUnavailableView {
            Label {
                Text("Open Oyna on your other device")
            } icon: {
                OynaMarkView(size: 64)
            }
        } description: {
            Text("Both devices need to be on the same Wi-Fi. It will appear here by itself.")
        } actions: {
            HStack(spacing: 8) {
                ProgressView()
                Text("Looking nearby…").foregroundStyle(.secondary)
            }
        }
    }
}

// MARK: - This device

/// "This device" on iPhone and iPad: what other devices can do with it, and
/// which devices trust it (§4, §7 honest limits).
struct ThisDevicePage: View {
    @State private var trusted: [TrustedDevice] = []
    @State private var loadError: String?

    var body: some View {
        Form {
            Section {
                VStack(spacing: 12) {
                    OynaMarkView(size: 56)
                    Text(UIDevice.current.name).font(.title2.weight(.semibold))
                    Text("Your other devices can't open this \(UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"). Apple doesn't allow other devices to control it.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 12)
            }
            Section {
                if trusted.isEmpty {
                    Text(loadError ?? String(localized: "Devices you add appear here."))
                        .foregroundStyle(.secondary)
                }
                ForEach(trusted, id: \.publicKey) { device in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(device.name.isEmpty ? String(localized: "Unnamed device") : device.name)
                        Text(device.permissions.control ? "Can be opened and controlled" : "Can be viewed")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .swipeActions {
                        Button("Remove", role: .destructive) { revoke(device) }
                    }
                }
            } header: {
                Text("Trusted devices")
            } footer: {
                Text("Removing a device means it has to be added again.")
            }
        }
        .navigationTitle(UIDevice.current.userInterfaceIdiom == .pad ? "This iPad" : "This iPhone")
        .task { load() }
    }

    private func load() {
        do {
            trusted = try CoreDevice.shared.core.trustedDevices()
            loadError = nil
        } catch {
            loadError = String(localized: "The list of trusted devices couldn't be read.")
        }
    }

    private func revoke(_ device: TrustedDevice) {
        do {
            _ = try CoreDevice.shared.core.revoke(publicKey: device.publicKey)
        } catch {
            loadError = String(localized: "That device couldn't be removed. Try again.")
        }
        load()
    }
}

// MARK: - Settings

/// Settings is a sheet (§4): rare choices only. Quality, codec and touch mode
/// are chosen automatically; their knobs live behind the developer toggle.
struct SettingsSheet: View {
    @Bindable var session: ClientSession
    @Environment(\.dismiss) private var dismiss
    @State private var developer = DeveloperMode.isOn
    @State private var versionTaps = 0
    @State private var touchPadOn = TouchPadSetting.isOn
    @State private var rightSide = TouchPadLayoutStore.rightSide
    @State private var largerControls = TouchPadLayoutStore.scale > 100

    var body: some View {
        NavigationStack {
            Form {
                Section("How touch works") {
                    Text("Tap to click, drag to move with the left button held, and hold then release to right-click. Slide two fingers to scroll. Pinch to zoom. Tap with three fingers to show the controls.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Section("Controllers") {
                    Toggle("On-screen gamepad", isOn: $touchPadOn)
                    Picker("Right side", selection: $rightSide) {
                        Text("Right stick").tag(RightSideModeFfi.rightStick)
                        Text("Mouse look").tag(RightSideModeFfi.relativeMouse)
                    }
                    Toggle("Larger controls", isOn: $largerControls)
                    Text("The gamepad appears over the picture when no controller is connected. Mouse look turns the right half into a pointer, for games that aim with the mouse. Larger controls draws every control half again as big without moving it.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                if developer {
                    StreamSettingsView(session: session)
                    Section("Connection options") {
                        Toggle("Try UDP video", isOn: $session.settings.udp)
                        Picker("Codec", selection: $session.settings.codec) {
                            ForEach(VideoCodec.allCases) { codec in Text(codec.name).tag(codec) }
                        }
                    }
                }
                Section("About") {
                    Button {
                        versionTaps += 1
                        if versionTaps >= 5 {
                            developer.toggle()
                            DeveloperMode.isOn = developer
                            versionTaps = 0
                        }
                    } label: {
                        LabeledContent("Version", value: version)
                    }
                    .foregroundStyle(.primary)
                    .sensoryFeedback(.success, trigger: developer)
                    if developer {
                        Toggle("Show technical details", isOn: $developer)
                            .onChange(of: developer) { DeveloperMode.isOn = developer }
                    }
                }
            }
            .onChange(of: touchPadOn) { TouchPadSetting.isOn = touchPadOn }
            .onChange(of: rightSide) { TouchPadLayoutStore.rightSide = rightSide }
            .onChange(of: largerControls) {
                TouchPadLayoutStore.scale = largerControls ? 150 : 100
                session.applyTouchScale()
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
    }

    private var version: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "?"
    }
}

/// Developer path (N6): open a device discovery cannot see.
struct AddressSheet: View {
    @Bindable var session: ClientSession
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                TextField("Remote address", text: $session.settings.host)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .accessibilityIdentifier("hostAddress")
                    .onChange(of: session.settings.host) {
                        if session.settings.host != session.settings.serviceName { session.settings.serviceName = nil }
                    }
                TextField("Port", value: $session.settings.port, format: .number.grouping(.never))
                    .keyboardType(.numberPad)
                TextField("Long code from an older host", text: $session.pairingCode)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("pairingCode")
                Button("Pair with this host", systemImage: "person.badge.key") {
                    dismiss()
                    session.pair()
                }
                .accessibilityIdentifier("pairDeviceButton")
                Button("Connect", systemImage: "play.fill") {
                    dismiss()
                    session.connect()
                }
                .disabled(!session.settings.isValid)
                .accessibilityIdentifier("addressConnectButton")
            }
            .navigationTitle("Open by address")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .onAppear { session.newHost() }
        }
    }
}

// MARK: - Pairing

/// F2: both screens show the same six digits and four emblems.
struct PairingSheet: View {
    let prompt: PairingPrompt
    let answer: (CorePairingChoice) -> Void
    @State private var answered = false

    var body: some View {
        VStack(spacing: 22) {
            OynaMarkView(size: 40)
            VStack(spacing: 6) {
                Text("Add \(prompt.peerName)?").font(.title2.weight(.semibold))
                Text("Check that both screens show the same code.").foregroundStyle(.secondary)
            }
            .multilineTextAlignment(.center)
            VStack(spacing: 16) {
                Text(prompt.digits)
                    .font(.system(size: 54, weight: .semibold, design: .rounded))
                    .monospacedDigit()
                    .tracking(4)
                    .accessibilityLabel(Text("Code \(prompt.digits)"))
                EmblemShapesView(shapes: prompt.shapes, colors: prompt.colors)
            }
            .padding(.vertical, 22)
            .padding(.horizontal, 28)
            .glassEffect(.regular, in: .rect(cornerRadius: 28))
            Text("Same on both screens?").font(.headline)
            HStack(spacing: 12) {
                Button("No") { finish(.reject) }
                    .buttonStyle(.glass)
                    .controlSize(.large)
                Button("Yes, Trust It") { finish(.accept) }
                    .buttonStyle(.glassProminent)
                    .controlSize(.large)
            }
            Button("Just This Once") { finish(.acceptOnce) }
                .buttonStyle(.glass)
                .controlSize(.large)
            Text("Just This Once lets it in for this visit only. It is not saved, and next time it needs a new code.")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            Button("Can't see the other screen?") { finish(.showOnly) }
                .font(.callout)
        }
        .padding(28)
        .presentationDetents([.large])
        .interactiveDismissDisabled()
        .sensoryFeedback(.success, trigger: answered)
    }

    private func finish(_ choice: CorePairingChoice) {
        switch choice {
        case .accept, .acceptOnce: answered = true
        default: break
        }
        answer(choice)
    }
}
