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
    @State private var addressSheet = false

    var body: some View {
        NavigationSplitView {
            List(selection: $model.place) {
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
            switch model.place ?? .devices {
            case .devices:
                DevicesGrid(
                    model: model,
                    host: host,
                    probe: probe,
                    onFixPermissions: onFixPermissions,
                    onAddress: { addressSheet = true }
                )
                .background(DeviceListVisibility(model: model, showPreviews: true))
                .navigationTitle(L("devices.title", "Devices"))
                .toolbar {
                    if !model.cards.isEmpty {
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

/// AppKit retains both the Devices window and the menu popover after they
/// close. SwiftUI's onDisappear can therefore miss the end of a scan.
struct DeviceListVisibility: NSViewRepresentable {
    let model: ViewerModel
    var showPreviews = false

    func makeNSView(context: Context) -> Observer {
        let view = Observer()
        view.model = model
        view.showPreviews = showPreviews
        return view
    }

    func updateNSView(_ view: Observer, context: Context) {}

    static func dismantleNSView(_ view: Observer, coordinator: ()) {
        view.detach()
        view.model = nil
    }

    final class Observer: NSView {
        weak var model: ViewerModel?
        var showPreviews = false
        private var watching = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            detach()
            guard let window else { return }
            NotificationCenter.default.addObserver(self, selector: #selector(updateVisibility),
                name: NSWindow.didChangeOcclusionStateNotification, object: window)
            NotificationCenter.default.addObserver(self, selector: #selector(stop),
                name: NSWindow.willCloseNotification, object: window)
            // Avoid publishing model changes during a SwiftUI layout pass.
            DispatchQueue.main.async { [weak self] in self?.updateVisibility() }
        }

        func detach() {
            NotificationCenter.default.removeObserver(self, name: NSWindow.didChangeOcclusionStateNotification, object: nil)
            NotificationCenter.default.removeObserver(self, name: NSWindow.willCloseNotification, object: nil)
            stop()
        }

        @objc private func updateVisibility() {
            guard let window, window.isVisible, window.occlusionState.contains(.visible) else {
                stop()
                return
            }
            guard !watching, let model else { return }
            watching = true
            model.startWatching(showPreviews: showPreviews)
        }

        @objc private func stop() {
            guard watching else { return }
            watching = false
            model?.stopWatching(showPreviews: showPreviews)
        }
    }
}

// MARK: - Devices

struct DevicesGrid: View {
    @ObservedObject var model: ViewerModel
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe
    var onFixPermissions: () -> Void
    var onAddress: () -> Void

    @State private var managingDevice: TrustedDevice?
    @State private var renamingDevice: TrustedDevice?
    @State private var pendingRemove: TrustedDevice?

    private let columns = [GridItem(.adaptive(minimum: 300, maximum: 420), spacing: 18, alignment: .top)]

    var body: some View {
        Group {
            if model.cards.isEmpty && !showsBanners {
                emptyView
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 22) {
                        banners
                        if model.cards.isEmpty {
                            emptyView.frame(minHeight: 260)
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

    private var emptyView: some View {
        EmptyDevicesView(
            looking: !model.hasScannedOnce,
            onShowCode: host.isRunning ? { host.pairDevice() } : nil,
            onShare: probe.role.needsHostPermissions ? { model.place = .thisMac } : nil,
            onAddress: onAddress
        )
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
                Button(L("devices.dismiss", "Got it")) {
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
                        // Pictures only exist for the person's own devices, so each
                        // section has one card size and the rows line up.
                        DeviceCardView(card: card, compact: !card.isMine,
                                       preview: model.previewImages[card.id],
                                       justAdded: model.justAdded == card.id) {
                            model.activate(card)
                        }
                        .contextMenu { menu(for: card) }
                    }
                }
            }
        }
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

extension DeviceCard {
    /// The picture that stands for this device: laptop, phone, tablet or desktop.
    var symbolName: String {
        if isLoginWindow { return "lock.display" }
        let lower = displayName.lowercased()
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

/// One device: picture area, name and one status line. Click opens it.
struct DeviceCardView: View {
    let card: DeviceCard
    var compact = false
    /// The last still picture of this device's screen, for the person's own devices.
    var preview: NSImage? = nil
    let justAdded: Bool
    let onOpen: () -> Void
    @State private var hovering = false
    @State private var bloomScale: CGFloat = 1
    @State private var bloomRing: Double = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: onOpen) {
            VStack(spacing: 0) {
                if !compact {
                    Color.clear.aspectRatio(16 / 9, contentMode: .fit)
                        .overlay { thumbnail }
                        .clipped()
                }
                plate
            }
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(hovering ? Color.oynaAccent : Color.primary.opacity(0.1), lineWidth: 1)
            }
            .shadow(color: .black.opacity(hovering ? 0.18 : 0.08), radius: hovering ? 14 : 6, y: hovering ? 6 : 2)
            .scaleEffect(hovering && !reduceMotion ? 1.015 : 1)
            .overlay {
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(Color.oynaAccent, lineWidth: 3)
                    .opacity(bloomRing)
            }
            .scaleEffect(bloomScale)
            .opacity(card.isKnown && !card.isNearby && !card.direct ? 0.85 : 1)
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
        .accessibilityAction { onOpen() }
        .accessibilityLabel(card.displayName)
        .accessibilityValue(card.statusLine)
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

    private var busy: Bool {
        card.phase == .connecting || card.phase == .pairing || card.phase == .waking
    }

    private var thumbnail: some View {
        ZStack {
            RadialGradient(colors: [Color.oynaAccent.opacity(0.32), Color.oynaAccent.opacity(0.06)],
                           center: .center, startRadius: 8, endRadius: 160)
            if busy {
                ProgressView().controlSize(compact ? .small : .regular)
            } else if let preview, !compact {
                Image(nsImage: preview).resizable().interpolation(.medium)
                    .scaledToFit().transition(.opacity).accessibilityHidden(true)
            } else {
                Image(systemName: card.symbolName)
                    .font(.system(size: compact ? 22 : 56, weight: .light))
                    .foregroundStyle(Color.oynaAccent)
            }
        }
    }

    private var plate: some View {
        HStack(spacing: 10) {
            if compact {
                thumbnail.frame(width: 44, height: 44).clipShape(RoundedRectangle(cornerRadius: 12))
            }
            VStack(alignment: .leading, spacing: 4) {
                Text(card.displayName).font(.headline).lineLimit(2)
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    Circle().fill(statusDotColor).frame(width: 7, height: 7)
                    Text(card.statusLine).font(.callout).foregroundStyle(statusColor).lineLimit(2)
                }
            }
            Spacer(minLength: 0)
            if let actionSymbol {
                Image(systemName: actionSymbol)
                    .foregroundStyle(Color.oynaAccent)
                    .frame(width: 28, height: 28)
                    .background(Color.oynaAccent.opacity(0.1), in: Circle())
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// Nil when a click cannot open the device now: it is off, or nobody has
    /// signed in there. The click still explains why.
    private var actionSymbol: String? {
        if card.phase == .open { return "macwindow.on.rectangle" }
        if card.isLoginWindow { return nil }
        if !card.isKnown { return "plus" }
        if !card.isNearby && !card.direct { return card.stored?.canWake == true ? "power" : nil }
        return "play.fill"
    }

    private var statusColor: Color {
        if case .failed = card.phase { return .orange }
        return .secondary
    }

    private var statusDotColor: Color {
        if case .failed = card.phase { return .orange }
        if card.phase == .unreachable { return .secondary }
        if card.isLoginWindow { return .orange }
        if !card.isKnown { return Color.oynaAccent }
        return card.isNearby ? .green : .secondary
    }
}

/// No devices yet: say what to do and keep watching (F1 step 2).
struct EmptyDevicesView: View {
    let looking: Bool
    /// Shows the code a phone scans; nil while this Mac is not shared.
    let onShowCode: (() -> Void)?
    /// Goes to the sharing switch; nil when this Mac only views other screens.
    let onShare: (() -> Void)?
    let onAddress: () -> Void

    var body: some View {
        VStack(spacing: 16) {
            OynaMark(size: 64)
            Text(L("devices.empty_title", "Open Oyna on your other device"))
                .font(OynaFont.title2)
            Text(L("devices.empty_body",
                   "Both devices need to be on the same Wi-Fi. It will appear here by itself."))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380)
            Group {
                if let onShowCode {
                    Button(action: onShowCode) {
                        Label(L("devices.show_code", "Show a code to scan"), systemImage: "qrcode")
                    }
                } else if let onShare {
                    Button(L("devices.share_first", "Share this Mac…"), action: onShare)
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            .tint(Color.oynaAccent)
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(looking ? L("devices.looking", "Looking nearby…") : L("devices.watching", "Watching for devices"))
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            Button(L("devices.by_address", "Open by address…"), action: onAddress)
                .buttonStyle(.link)
                .font(.callout)
        }
        .padding(40)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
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
                HStack(spacing: 12) {
                    Image(systemName: "laptopcomputer")
                        .font(.largeTitle)
                        .foregroundStyle(Color.oynaAccent)
                        .accessibilityHidden(true)
                    Text(host.deviceName)
                        .font(OynaFont.title2)
                        .textSelection(.enabled)
                }
                .padding(.vertical, 6)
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
                Text(L("pair_sheet.instructions", "Compare the code and shapes on both screens. Cancel if anything differs."))
                    .foregroundStyle(.secondary)
            }
            VStack(spacing: 14) {
                Text(grouped(prompt.digits))
                    .font(OynaFont.digits(size: 52))
                    .tracking(4).lineLimit(1).minimumScaleFactor(0.65)
                    .accessibilityLabel(LF("pair_sheet.code_label", "Code %@", prompt.digits))
                EmblemRepresentable(shapes: prompt.shapes, colors: prompt.colors)
                    .frame(width: 206, height: 44)
            }
            .padding(.vertical, 20)
            .padding(.horizontal, 32)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 24, style: .continuous))

            if typing {
                TextField(L("pair_sheet.type_placeholder", "The six digits on the other screen"), text: $typed)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 280)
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
                    .disabled(typed.count < 4)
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
                    .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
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

    private func grouped(_ digits: String) -> String {
        guard digits.count == 6 else { return digits }
        return "\(digits.prefix(3)) \(digits.suffix(3))"
    }
}

/// Developer path (N6): open a device discovery cannot see.
struct AddressSheet: View {
    let onOpen: (String, String) -> Void
    let onCancel: () -> Void
    @State private var address = ""
    @State private var code = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L("address.field", "Address")).font(.headline)
            TextField("192.168.1.10:5901", text: $address)
                .accessibilityLabel(L("address.field", "Address"))
            SecureField(L("address.code", "Long code (older devices only)"), text: $code)
                .padding(.bottom, 4)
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
