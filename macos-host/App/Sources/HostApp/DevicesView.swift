import AppKit
import OynaHostFfi
import OynaHostKit
import OynaStreamCore
import SwiftUI

/// The two places the Devices window shows. The session is its own window and
/// Settings is a sheet-like window, so nothing else is top level (§4, N3).
enum DevicesPlace: Hashable {
    case devices
    case thisMac
}

/// The main window: your devices as live cards, and this Mac's sharing state.
struct DevicesView: View {
    @ObservedObject var model: ViewerModel
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe
    var onSettings: () -> Void
    var onFixPermissions: () -> Void
    @State private var place: DevicesPlace? = .devices
    @State private var addressSheet = false

    var body: some View {
        NavigationSplitView {
            List(selection: $place) {
                Label(L("devices.title", "Devices"), systemImage: "rectangle.on.rectangle")
                    .tag(DevicesPlace.devices)
                Label(L("this_mac.title", "This Mac"), systemImage: "laptopcomputer")
                    .badge(host.viewers.isEmpty ? 0 : host.viewers.count)
                    .tag(DevicesPlace.thisMac)
            }
            .navigationSplitViewColumnWidth(min: 170, ideal: 190, max: 240)
            .safeAreaInset(edge: .bottom) {
                // The Mac way to Settings: its own window, and ⌘, from here.
                Button(action: onSettings) {
                    Label(L("devices.settings", "Settings"), systemImage: "gearshape")
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .keyboardShortcut(",", modifiers: .command)
                .help(L("devices.settings", "Settings") + " (⌘,)")
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                .padding(12)
            }
        } detail: {
            switch place ?? .devices {
            case .devices:
                DevicesGrid(
                    model: model,
                    host: host,
                    probe: probe,
                    onFixPermissions: onFixPermissions
                )
                .navigationTitle(L("devices.title", "Devices"))
                .toolbar {
                    if DeveloperMode.isOn {
                        ToolbarItem {
                            Button {
                                addressSheet = true
                            } label: {
                                Label(L("devices.by_address", "Open by address…"), systemImage: "network")
                            }
                            .help(L("devices.by_address", "Open by address…"))
                        }
                    }
                }
            case .thisMac:
                ThisMacView(host: host, probe: probe)
                    .navigationTitle(L("this_mac.title", "This Mac"))
            }
        }
        .frame(minWidth: 760, minHeight: 520)
        .onAppear { model.startWatching() }
        .onDisappear { model.stopWatching() }
        .sheet(item: $model.pairing) { prompt in
            PairingSheet(
                prompt: prompt,
                myDevicesCount: model.myDevices.count,
                softCap: model.myDevicesSoftCap
            ) { choice in
                model.answerPairing(choice)
            }
        }
        .sheet(isPresented: $addressSheet) {
            AddressSheet { address, code in
                addressSheet = false
                model.connect(address: address, pinnedCode: code)
            } onCancel: {
                addressSheet = false
            }
        }
    }
}

// MARK: - Devices

struct DevicesGrid: View {
    @ObservedObject var model: ViewerModel
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe
    var onFixPermissions: () -> Void

    @State private var managingDevice: TrustedDevice?
    @State private var renamingDevice: TrustedDevice?
    @State private var pendingRemove: TrustedDevice?

    private let columns = [GridItem(.adaptive(minimum: 220, maximum: 300), spacing: 18)]

    var body: some View {
        Group {
            if model.cards.isEmpty && !showsBanners {
                EmptyDevicesView(looking: !model.hasScannedOnce, onAddDevice: { host.pairDevice() })
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 22) {
                        banners
                        if model.cards.isEmpty {
                            EmptyDevicesView(looking: !model.hasScannedOnce, onAddDevice: { host.pairDevice() })
                                .frame(minHeight: 260)
                        } else {
                            section(L("devices.section_mine", "My Devices"), cards: model.cards.filter(\.isMine))
                            section(L("devices.section_saved", "Saved"), cards: model.cards.filter(\.isSaved))
                            section(L("devices.nearby", "Nearby"), cards: model.cards.filter { !$0.isKnown })
                        }
                        if !model.status.isEmpty {
                            Text(model.status)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                        if let actionError = model.deviceActionError {
                            Text(actionError)
                                .font(.callout)
                                .foregroundStyle(.red)
                        }
                    }
                    .padding(24)
                }
            }
        }
        .sheet(item: $managingDevice) { device in
            DeviceManageSheet(
                device: device,
                model: model,
                onDismiss: { managingDevice = nil }
            )
        }
        .sheet(item: $renamingDevice) { device in
            NicknameEditSheet(device: device) { newNickname in
                model.setNickname(device, nickname: newNickname)
                renamingDevice = nil
            } onCancel: {
                renamingDevice = nil
            }
        }
        .confirmationDialog(
            Text(LF("devices.remove_title",
                    "Remove %@?",
                    pendingRemove?.displayName ?? L("devices.this_device", "this device"))),
            isPresented: Binding(get: { pendingRemove != nil },
                                 set: { if !$0 { pendingRemove = nil } })) {
            Button(L("devices.remove", "Remove"), role: .destructive) {
                if let device = pendingRemove {
                    model.removeStoredDevice(device)
                }
                pendingRemove = nil
            }
            Button(L("devices.cancel", "Cancel"), role: .cancel) { pendingRemove = nil }
        } message: {
            if pendingRemove?.tier == .mine {
                Text(L("devices.remove_mine_message", "Removes it from all your devices."))
            } else {
                Text(L("devices.remove_saved_message", "It will have to pair again before it can see this Mac."))
            }
        }
    }

    private var showsBanners: Bool {
        (probe.role.needsHostPermissions && host.needsPermissions)
            || model.pairingNotice != nil
            || !model.staleMyDevices.isEmpty
            || (!probe.hasSeenHint("first_drop") && !model.cards.filter(\.isKnown).isEmpty)
    }

    @ViewBuilder
    private var banners: some View {
        if probe.role.needsHostPermissions && host.needsPermissions {
            HStack(spacing: 12) {
                Image(systemName: "hand.raised.fill")
                    .font(.title3)
                    .foregroundStyle(.orange)
                VStack(alignment: .leading, spacing: 2) {
                    Text(L("devices.permissions_banner_title", "Permissions needed to share this Mac"))
                        .font(.callout.weight(.semibold))
                    Text(host.permissionsSummary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button(L("devices.permissions_banner_action", "Review Permissions…"), action: onFixPermissions)
                    .oynaGlassButton()
            }
            .padding(12)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }

        if let notice = model.pairingNotice {
            HStack(spacing: 12) {
                Image(systemName: "info.circle.fill")
                    .foregroundStyle(Color.oynaAccent)
                Text(notice)
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer()
                Button(L("devices.dismiss", "Dismiss")) {
                    model.pairingNotice = nil
                }
                .oynaGlassButton()
            }
            .padding(12)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }

        if !model.staleMyDevices.isEmpty {
            StaleDevicesBanner(
                devices: model.staleMyDevices,
                onKeep: { model.keepStaleDevices() },
                onRemove: { model.removeStaleDevices() }
            )
        }

        if !probe.hasSeenHint("first_drop") && !model.cards.filter(\.isKnown).isEmpty {
            HStack(spacing: 12) {
                Image(systemName: "lightbulb.fill")
                    .foregroundStyle(Color.oynaAccent)
                Text(L("hint.first_drop", "Tip: Drop files onto any open device window to send them directly."))
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer()
                Button(L("hint.got_it", "Got it")) {
                    probe.markHintSeen("first_drop")
                }
                .oynaGlassButton()
            }
            .padding(12)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
    }

    @ViewBuilder
    private func section(_ title: String, cards: [DeviceCard]) -> some View {
        if !cards.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Text(title)
                    .font(.headline)
                    .foregroundStyle(.secondary)
                LazyVGrid(columns: columns, alignment: .leading, spacing: 18) {
                    ForEach(cards) { card in
                        DeviceCardView(card: card, preview: model.previewImages[card.id],
                                       justAdded: model.justAdded == card.id,
                                       connectedNow: isConnectedNow(card)) {
                            model.activate(card)
                        }
                        .contextMenu { menu(for: card) }
                    }
                }
            }
        }
    }

    /// Whether this paired device has a session open on this Mac right now,
    /// matched by its device key (names repeat; keys do not).
    private func isConnectedNow(_ card: DeviceCard) -> Bool {
        guard let key = card.stored?.publicKey else { return false }
        return host.viewers.contains { $0.publicKey == key }
    }

    @ViewBuilder
    private func menu(for card: DeviceCard) -> some View {
        Button(card.isKnown ? L("card.menu_open", "Open") : L("card.menu_add", "Add")) {
            model.activate(card)
        }
        if card.phase == .open {
            Button(L("card.menu_send_files", "Send Files…")) { model.chooseAndSendFiles() }
            Button(L("card.menu_close", "Close")) { model.disconnect() }
        }
        if let stored = card.stored {
            if stored.canWake && !card.isNearby && card.phase != .waking {
                Button(L("card.menu_wake", "Wake")) { model.wake(card) }
            }
            Divider()
            Button(L("devices.manage", "Device Settings…")) { managingDevice = stored }
            Button(L("devices.rename", "Rename…")) { renamingDevice = stored }
            if stored.tier == .saved {
                Button(L("devices.make_mine", "Make it my device")) { model.promoteToMine(stored) }
            }
            Divider()
            Button(L("devices.remove", "Remove"), role: .destructive) { pendingRemove = stored }
        } else if card.isKnown {
            Divider()
            Button(L("card.menu_forget", "Remove from This List")) { model.forget(card) }
        }
        if DeveloperMode.showsDetails {
            Divider()
            Text("\(card.host):\(card.port) · \(card.role)")
        }
    }
}

/// Row/card details sheet for Saved and My Devices actions (task 27).
struct DeviceManageSheet: View {
    let initialDevice: TrustedDevice
    @ObservedObject var model: ViewerModel
    let onDismiss: () -> Void

    @State private var nicknameText: String
    @State private var confirmRemove = false

    init(device: TrustedDevice, model: ViewerModel, onDismiss: @escaping () -> Void) {
        self.initialDevice = device
        self.model = model
        self.onDismiss = onDismiss
        self._nicknameText = State(initialValue: device.nickname ?? "")
    }

    private var currentDevice: TrustedDevice {
        (model.myDevices + model.savedDevices).first(where: { $0.publicKey == initialDevice.publicKey }) ?? initialDevice
    }

    var body: some View {
        let device = currentDevice
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.displayName).font(.title3.weight(.semibold))
                    Text("\(device.platform) · \(device.tier == .mine ? L("devices.section_mine", "My Devices") : L("devices.section_saved", "Saved"))")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button(L("devices.done", "Done"), action: onDismiss)
                    .keyboardShortcut(.defaultAction)
            }

            Form {
                Section(L("devices.rename_title", "Rename on this device only")) {
                    HStack {
                        TextField(device.name, text: $nicknameText)
                        Button(L("devices.save", "Save")) {
                            model.setNickname(device, nickname: nicknameText)
                        }
                    }
                }

                if device.tier == .saved {
                    Section(L("devices.saved_options", "Permissions & consent")) {
                        Toggle(L("devices.ask_each_time", "Ask me each time"), isOn: Binding(
                            get: { device.askEachTime },
                            set: { model.setAskEachTime(device, ask: $0) }
                        ))
                        Toggle(L("devices.clipboard", "Clipboard"), isOn: Binding(
                            get: { device.canClipboard },
                            set: { model.setClipboardAllowed(device, allowed: $0) }
                        ))
                        Toggle(L("devices.files", "Files"), isOn: Binding(
                            get: { device.canFiles },
                            set: { model.setFilesAllowed(device, allowed: $0) }
                        ))
                    }
                    Section {
                        Button(L("devices.make_mine", "Make it my device")) {
                            model.promoteToMine(device)
                        }
                    }
                }

                Section {
                    Button(L("devices.remove", "Remove"), role: .destructive) {
                        confirmRemove = true
                    }
                    if device.tier == .mine {
                        Text(L("devices.remove_mine_message", "Removes it from all your devices."))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .formStyle(.grouped)
        }
        .padding(20)
        .frame(width: 440, height: device.tier == .saved ? 430 : 320)
        .confirmationDialog(
            Text(LF("devices.remove_title", "Remove %@?", device.displayName)),
            isPresented: $confirmRemove
        ) {
            Button(L("devices.remove", "Remove"), role: .destructive) {
                model.removeStoredDevice(device)
                onDismiss()
            }
            Button(L("devices.cancel", "Cancel"), role: .cancel) {}
        } message: {
            if device.tier == .mine {
                Text(L("devices.remove_mine_message", "Removes it from all your devices."))
            } else {
                Text(L("devices.remove_saved_message", "It will have to pair again before it can see this Mac."))
            }
        }
    }
}

/// One device: picture area, name and one status line. Click opens it.
struct DeviceCardView: View {
    let card: DeviceCard
    /// The last still picture of this device's screen, for the person's own devices.
    var preview: NSImage? = nil
    let justAdded: Bool
    /// It has a session open on this Mac right now (a phone using this Mac).
    var connectedNow: Bool = false
    let onOpen: () -> Void
    @State private var hovering = false
    @State private var bloomScale: CGFloat = 1
    @State private var bloomRing: Double = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: onOpen) {
            ZStack(alignment: .bottomLeading) {
                // Only the picture fades for one of your devices that isn't
                // around; the name plate keeps full contrast so it stays
                // readable, and a new device nearby is never faded.
                thumbnail
                    .opacity(card.isKnown && !card.isNearby ? 0.6 : 1)
                plate
            }
            .aspectRatio(16 / 10, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous)
                    .strokeBorder(card.isKnown ? Color.primary.opacity(0.08) : Color.secondary.opacity(0.5),
                                  style: StrokeStyle(lineWidth: 1, dash: card.isKnown ? [] : [5, 4]))
            }
            .shadow(color: .black.opacity(hovering ? 0.18 : 0.08), radius: hovering ? 14 : 6, y: hovering ? 6 : 2)
            .scaleEffect(hovering ? 1.02 : 1)
            .overlay {
                RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous)
                    .strokeBorder(Color.oynaAccent, lineWidth: 3)
                    .opacity(bloomRing)
            }
            .scaleEffect(bloomScale)
        }
        .buttonStyle(.plain)
        .onHover { inside in
            withAnimation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion)) { hovering = inside }
        }
        // The card is usually already on screen as a nearby card, so the
        // Bloom starts on the change, not only on appear.
        .onAppear { if justAdded { playBloom() } }
        .onChange(of: justAdded) { added in if added { playBloom() } }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(card.displayName)
        .accessibilityValue(statusText)
        .accessibilityHint(card.isKnown
                           ? L("card.hint_open", "Opens this device in a window")
                           : L("card.hint_add", "Adds this device after you compare a code"))
        .accessibilityAddTraits(.isButton)
    }

    /// F2 step 3: the card blooms as the device becomes added.
    private func playBloom() {
        bloomRing = 1
        if !reduceMotion { bloomScale = 0.92 }
        withAnimation(OynaMotion.pick(OynaMotion.bloom, reduceMotion: reduceMotion)) { bloomScale = 1 }
        withAnimation(.easeOut(duration: reduceMotion ? 0.15 : 0.9)) { bloomRing = 0 }
    }

    private var thumbnail: some View {
        ZStack {
            LinearGradient(colors: [Color.oynaAccent.opacity(card.isKnown ? 0.55 : 0.18),
                                    Color.oynaAccent.opacity(card.isKnown ? 0.22 : 0.06)],
                           startPoint: .topLeading, endPoint: .bottomTrailing)
            if let preview {
                Image(nsImage: preview)
                    .resizable()
                    .interpolation(.medium)
                    .aspectRatio(contentMode: .fill)
                    .transition(.opacity)
                    .accessibilityHidden(true)
            } else {
                Image(systemName: deviceSymbol(name: card.displayName, platform: card.stored?.platformRaw,
                                               isLoginWindow: card.isLoginWindow))
                    .font(.system(size: 42, weight: .light))
                    .foregroundStyle(.white.opacity(0.85))
                    .offset(y: -14)
            }
            if card.phase == .connecting || card.phase == .pairing || card.phase == .waking {
                ProgressView()
                    .controlSize(.regular)
                    .offset(y: -14)
                    .padding(14)
                    .oynaGlass(in: Circle())
                    .offset(y: 0)
            }
        }
    }

    private var plate: some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(card.displayName)
                    .font(.headline)
                    .lineLimit(1)
                HStack(spacing: 5) {
                    Circle()
                        .fill(statusDotColor)
                        .frame(width: 7, height: 7)
                        .accessibilityHidden(true)
                    Text(statusText)
                        .font(.caption)
                        .foregroundStyle(statusColor)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 0)
            if !card.isKnown {
                Text(L("card.nearby_tag", "Nearby"))
                    .font(.caption2.weight(.semibold))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(Color.secondary.opacity(0.18), in: Capsule())
            } else if card.phase == .open {
                Image(systemName: "rectangle.inset.filled.on.rectangle")
                    .foregroundStyle(Color.oynaAccent)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .padding(8)
    }

    private var statusColor: Color {
        if case .failed = card.phase { return .orange }
        return .secondary
    }

    /// Whether the card is resting, so a live state can replace its line.
    private var isResting: Bool { card.phase == .idle || card.phase == .unreachable }

    /// The line under the name. A device using this Mac says so; a paired
    /// phone, which never shows up nearby, says when it last connected.
    private var statusText: String {
        guard isResting else { return card.statusLine }
        if connectedNow { return L("card.connected_now", "Connected now") }
        if card.opensThisMacOnly, let lastSeen = card.stored?.lastSeen, lastSeen > 0 {
            var seen = card
            seen.lastUsed = Date(timeIntervalSince1970: TimeInterval(lastSeen))
            if let line = seen.lastUsedLine { return "\(card.statusLine) · \(line)" }
        }
        return card.statusLine
    }

    private var statusDotColor: Color {
        if case .failed = card.phase { return .orange }
        if connectedNow && isResting { return .green }
        if card.phase == .unreachable { return .secondary }
        if card.isLoginWindow { return .orange }
        if !card.isKnown { return Color.oynaAccent }
        return card.isNearby ? .green : .secondary
    }

    private func deviceSymbol(name: String, platform: Platform?, isLoginWindow: Bool) -> String {
        if isLoginWindow { return "lock.display" }
        let lower = name.lowercased()
        if platform == .ios || platform == .android {
            return lower.contains("ipad") || lower.contains("tab") ? "ipad" : "iphone"
        }
        if lower.contains("ipad") || lower.contains("tablet") || lower.contains("galaxy tab") || lower.contains("surface pro") {
            return "ipad"
        }
        if lower.contains("iphone") || lower.contains("phone") || lower.contains("android") || lower.contains("galaxy")
            || lower.contains("pixel") || lower.contains("redmi") || lower.contains("honor") || lower.contains("xiaomi") || lower.contains("oneplus") {
            return "iphone"
        }
        if lower.contains("macbook") || lower.contains("laptop") || lower.contains("notebook")
            || lower.contains("thinkpad") || lower.contains("xps") || lower.contains("zenbook") {
            return "laptopcomputer"
        }
        return "desktopcomputer"
    }
}

/// No devices yet: say what to do and keep watching (F1 step 2).
struct EmptyDevicesView: View {
    let looking: Bool
    var onAddDevice: (() -> Void)? = nil
    @ObservedObject private var localNetwork = LocalNetworkProbe.shared

    var body: some View {
        VStack(spacing: 16) {
            OynaMark(size: 64)
            Text(L("devices.empty_title", "Open Oyna on your other device"))
                .font(OynaFont.title2)
            Text(L("devices.empty_body_add",
                   "Computers on the same Wi-Fi appear here by themselves. To add a phone or tablet, show it a code from this Mac."))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380)
            if let onAddDevice {
                Button(L("this_mac.add_device", "Add a device…"), action: onAddDevice)
                    .oynaProminentButton()
                    .controlSize(.large)
            }
            if localNetwork.access == .denied {
                // A refused grant is not "nothing nearby": say so, and where.
                VStack(spacing: 8) {
                    Label(L("devices.local_network_off", "Local Network is off for Oyna, so nothing nearby can show here."),
                          systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                        .multilineTextAlignment(.center)
                    Button(L("onboarding.open_settings", "Open Settings")) { localNetwork.openSettings() }
                }
            } else {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(looking ? L("devices.looking", "Looking nearby…") : L("devices.watching", "Watching for devices"))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(40)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // .contain, not .combine: the Add and Open Settings buttons must stay
        // reachable as buttons with VoiceOver.
        .accessibilityElement(children: .contain)
        .onAppear { localNetwork.check() }
    }
}

// MARK: - This Mac

/// "This device" on the Mac: whether it is shared, with whom, and one switch.
struct ThisMacView: View {
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe

    var body: some View {
        Form {
            Section {
                Toggle(isOn: Binding(get: { host.isRunning }, set: { $0 ? host.start() : host.stop() })) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L("this_mac.share", "Share this Mac"))
                            .font(.headline)
                        Text(host.sharingLine)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }
                .toggleStyle(.switch)
                .tint(.oynaAccent)
            }
            if !host.viewers.isEmpty {
                Section(L("this_mac.watching", "Watching now")) {
                    ForEach(host.viewers, id: \.peer) { viewer in
                        LabeledContent(viewer.displayName) {
                            Text(viewer.canControl
                                 ? L("this_mac.can_control", "Can control")
                                 : L("this_mac.view_only", "View only"))
                                .foregroundStyle(.secondary)
                        }
                    }
                    HStack {
                        Button(host.isPaused ? L("banner.resume", "Resume") : L("banner.pause", "Pause")) {
                            host.togglePause()
                        }
                        Button(L("banner.stop", "Stop"), role: .destructive) { host.stop() }
                    }
                }
            }
            Section {
                Button(L("this_mac.add_device", "Add a device…")) { host.pairDevice() }
                    .disabled(!host.isRunning)
            } footer: {
                if !host.isRunning {
                    Text(L("this_mac.add_device_off", "Turn on “Share this Mac” first, then add a device."))
                } else {
                    Text(L("this_mac.add_device_footer",
                           "For a device that can't find this Mac by itself. Usually your other devices add this Mac from their own Devices page."))
                }
            }
            if probe.role.needsHostPermissions && (!host.screenRecordingGranted || !host.accessibilityGranted) {
                Section(L("this_mac.permissions", "Needed to share")) {
                    if !host.screenRecordingGranted {
                        PermissionRow(title: L("onboarding.screen_recording", "Screen Recording"),
                                      reason: L("onboarding.screen_recording_reason", "Sends this Mac's screen to your devices."),
                                      action: host.openScreenRecordingSettings)
                    }
                    if !host.accessibilityGranted {
                        PermissionRow(title: L("onboarding.accessibility", "Accessibility"),
                                      reason: L("onboarding.accessibility_reason", "Lets a device you allow move the pointer and type."),
                                      action: host.openAccessibilitySettings)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .onAppear { host.refreshPermissions() }
    }
}

struct PermissionRow: View {
    let title: String
    let reason: String
    let action: () -> Void

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(reason).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Button(L("onboarding.open_settings", "Open Settings"), action: action)
        }
    }
}

// MARK: - Sheets

/// F2: both screens must show the same digits and the same four emblems.
/// Typing the code is the escape hatch when only one screen is visible.
struct PairingSheet: View {
    let prompt: ViewerPairingPrompt
    let myDevicesCount: Int
    let softCap: Int
    let onAnswer: (OynaHostFfi.PairingChoice) -> Void

    @State private var typing = false
    @State private var typed = ""

    var body: some View {
        VStack(spacing: 16) {
            OynaMark(size: 36)
            VStack(spacing: 6) {
                Text(LF("pair_sheet.title", "Add %@?", prompt.peerName))
                    .font(OynaFont.title2)
                Text(L("pair_sheet.instructions", "Check that both screens show the same code."))
                    .foregroundStyle(.secondary)
            }
            VStack(spacing: 14) {
                Text(groupedPairingDigits(prompt.digits))
                    .font(OynaFont.digits(size: 52))
                    .tracking(4)
                    .accessibilityLabel(LF("pair_sheet.code_label", "Code %@", prompt.digits))
                EmblemRepresentable(shapes: prompt.shapes, colors: prompt.colors)
                    .frame(width: 206, height: 44)
            }
            .padding(.vertical, 20)
            .padding(.horizontal, 32)
            .oynaGlass(in: RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous))

            if typing {
                TextField(L("pair_sheet.type_placeholder", "The six digits on the other screen"), text: $typed)
                    .textFieldStyle(.roundedBorder)
                    .font(OynaFont.digits(size: 20))
                    .multilineTextAlignment(.center)
                    .frame(width: 280)
                    // Six digits, nothing else: spaces and letters drop out as
                    // they're typed so the button only lights up when it can work.
                    .onChange(of: typed) { value in
                        let digits = String(value.filter { $0.isASCII && $0.isNumber }.prefix(6))
                        if digits != value { typed = digits }
                    }
            }

            if typing {
                HStack(spacing: 12) {
                    Button(L("pair_sheet.no", "No")) { onAnswer(.reject) }
                        .oynaGlassButton()
                        .keyboardShortcut(.cancelAction)
                    Button(L("pair_sheet.use_code", "Use This Code")) {
                        onAnswer(.enterCode(code: typed.trimmingCharacters(in: .whitespacesAndNewlines)))
                    }
                    .oynaProminentButton()
                    .disabled(typed.count != 6)
                    .keyboardShortcut(.defaultAction)
                }
                .controlSize(.large)
            } else {
                // One question decides the trust level: mine, saved, or this visit only.
                VStack(spacing: 4) {
                    Text(LF("pair_sheet.is_yours", "Is %@ your own device?", prompt.peerName))
                        .font(.headline)
                        .multilineTextAlignment(.center)
                    Text(L("pair_sheet.is_yours_hint", "Your own devices share clipboard, files and more."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }

                if myDevicesCount >= softCap {
                    Label {
                        Text(LF("pair_sheet.soft_cap_warning",
                                "You already have %d devices in My Devices. Are all of them yours?",
                                softCap))
                            .font(.caption)
                            .fixedSize(horizontal: false, vertical: true)
                    } icon: {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                    }
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: OynaRadius.panel, style: .continuous))
                }

                HStack(spacing: 12) {
                    Button(L("pair_sheet.no_save", "No, save it")) { onAnswer(.acceptSaved) }
                        .oynaGlassButton()
                    Button(L("pair_sheet.yes_mine", "Yes, it's mine")) { onAnswer(.acceptMine) }
                        .oynaProminentButton()
                        .keyboardShortcut(.defaultAction)
                }
                .controlSize(.large)

                VStack(spacing: 8) {
                    HStack(spacing: 20) {
                        Button(L("pair_sheet.once_visit", "Just this visit")) { onAnswer(.acceptOnce) }
                            .help(L("pair_sheet.once_hint", "Just This Once lets it in for this visit only. Nothing is saved."))
                        Button(L("pair_sheet.codes_differ", "The codes don't match")) { onAnswer(.reject) }
                            .keyboardShortcut(.cancelAction)
                    }
                    Button(L("pair_sheet.type_instead", "Can't see the other screen? Type its code")) { typing = true }
                }
                .buttonStyle(.link)
                .font(.callout)
            }
        }
        .padding(32)
        .frame(width: 540)
    }

}

/// "123 456": the six pairing digits in two groups of three, the same on every screen.
func groupedPairingDigits(_ digits: String) -> String {
    guard digits.count == 6 else { return digits }
    return "\(digits.prefix(3)) \(digits.suffix(3))"
}

/// Developer path (N6): open a device discovery cannot see.
struct AddressSheet: View {
    let onOpen: (String, String) -> Void
    let onCancel: () -> Void
    @State private var address = ""
    @State private var code = ""

    var body: some View {
        Form {
            TextField(L("address.field", "Address"), text: $address)
            TextField(L("address.code", "Long code (older devices only)"), text: $code)
            HStack {
                Spacer()
                Button(L("address.cancel", "Cancel"), action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button(L("address.open", "Open")) { onOpen(address, code) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(24)
        .frame(width: 380)
    }
}

/// SwiftUI has no sample-buffer layer host; this is layout only.
struct EmblemRepresentable: NSViewRepresentable {
    let shapes: [UInt8]
    let colors: [UInt8]

    func makeNSView(context: Context) -> EmblemView {
        EmblemView(shapes: shapes, colors: colors)
    }

    func updateNSView(_ view: EmblemView, context: Context) {}
}

/// One Devices window, reopened rather than duplicated.
@MainActor
final class DevicesWindowController {
    static let shared = DevicesWindowController()
    private var window: NSWindow?
    let model = ViewerModel()
    /// Set by the app delegate at launch; "This Mac" reads it.
    var host: HostModel?
    var probe: PermissionProbe?
    var onSettings: () -> Void = {}
    var onFixPermissions: () -> Void = {}

    func sendFiles() {
        guard model.session != nil else {
            show()
            model.status = L("devices.open_first", "Open one of your devices first, then send files to it.")
            return
        }
        model.chooseAndSendFiles()
    }

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        guard let host, let probe else { return }
        let root = DevicesView(
            model: model,
            host: host,
            probe: probe,
            onSettings: { [weak self] in self?.onSettings() },
            onFixPermissions: { [weak self] in self?.onFixPermissions() }
        )
        let window = NSWindow(contentViewController: NSHostingController(rootView: root))
        window.title = "Oyna"
        window.styleMask = [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]
        window.toolbarStyle = .unified
        window.setContentSize(NSSize(width: 900, height: 600))
        window.isReleasedWhenClosed = false
        window.setFrameAutosaveName("OynaDevices")
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
