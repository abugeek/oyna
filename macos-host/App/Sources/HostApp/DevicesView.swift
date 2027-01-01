import AppKit
import OynaDrop
import OynaHostFfi
import OynaHostKit
import OynaStreamCore
import SwiftUI

/// The three places of every Oyna app, in this order (§4). The session is its
/// own window, so nothing else is top level.
enum DevicesPlace: Hashable {
    case devices
    case thisMac
    case settings
}

/// The main window: your devices as live cards, this Mac's sharing state, and Settings.
struct DevicesView: View {
    @ObservedObject var model: ViewerModel
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe
    let settings: () -> SettingsView
    var onFixPermissions: () -> Void

    var body: some View {
        NavigationSplitView {
            List(selection: $model.place) {
                Label(L("devices.title", "Devices"), systemImage: "rectangle.on.rectangle")
                    .tag(DevicesPlace.devices)
                Label(L("this_mac.title", "This Mac"), systemImage: "laptopcomputer")
                    .badge(host.viewers.count)
                    .tag(DevicesPlace.thisMac)
                Label(L("devices.settings", "Settings"), systemImage: "gearshape")
                    .tag(DevicesPlace.settings)
            }
            .navigationSplitViewColumnWidth(min: 170, ideal: 190, max: 240)
            .background {
                // A menu-bar app has no app menu to carry ⌘, for it.
                Button("") { model.place = .settings }
                    .keyboardShortcut(",", modifiers: .command)
                    .opacity(0)
                    .accessibilityHidden(true)
            }
        } detail: {
            switch model.place ?? .devices {
            case .devices:
                DevicesGrid(
                    model: model,
                    host: host,
                    probe: probe,
                    onFixPermissions: onFixPermissions,
                    onAdd: { model.adding = true }
                )
                .background(DeviceListVisibility(model: model, showPreviews: true))
                .navigationTitle(L("devices.title", "Devices"))
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Button { model.adding = true } label: {
                            Label(L("add.title", "Add a device"), systemImage: "plus")
                                .labelStyle(.titleAndIcon)
                        }
                    }
                }
            case .thisMac:
                ThisMacView(host: host, probe: probe, model: model)
                    .navigationTitle(L("this_mac.title", "This Mac"))
            case .settings:
                settings()
                    .navigationTitle(L("devices.settings", "Settings"))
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
        .safeAreaInset(edge: .bottom) {
            if let name = model.listeningName {
                HStack {
                    Label(name, systemImage: "headphones")
                    Spacer()
                    Button("Stop listening") { model.stopListening() }
                }
                .padding().background(.regularMaterial)
            }
        }
        .sheet(isPresented: $model.adding) {
            AddDeviceSheet(model: model, host: host)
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
    var onAdd: () -> Void

    @State private var sharedPeer: DropDevice?
    @State private var managingDevice: TrustedDevice?
    @State private var renamingDevice: TrustedDevice?
    @State private var pendingRemove: TrustedDevice?
    @StateObject private var showing = ScreenShowing()
    /// The card a dragged photo would go to.
    @State private var dropTarget: DeviceCard.ID?

    /// The only device ready for files: a photo dropped beside its card is for it
    /// too. With more of them, it's for the nearest.
    private var onlyReady: DeviceCard? {
        let ready = model.cards.filter { MacDrop.device(for: $0) != nil }
        return ready.count == 1 ? ready[0] : nil
    }

    private func aim(at card: DeviceCard?) -> Binding<Bool> {
        Binding(get: { card != nil && dropTarget == card?.id }, set: { over in
            if over { dropTarget = card.flatMap { MacDrop.device(for: $0) == nil ? nil : $0.id } }
            else if dropTarget == card?.id { dropTarget = nil }
        })
    }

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
                .swipesCards()
            }
        }
        .onDrop(of: MacDrop.dragged, isTargeted: aim(at: onlyReady)) { MacDrop.take($0, for: nil) }
        .alert(LF("show.asking", "Asking %@…", showing.asking ?? ""),
               isPresented: Binding(get: { showing.asking != nil }, set: { _ in })) {
            Button(L("devices.cancel", "Cancel"), role: .cancel) { showing.cancel() }
        } message: {
            Text(L("show.asking_detail", "Accept it there to see this screen."))
        }
        .alert(showing.failure?.title ?? "",
               isPresented: Binding(get: { showing.failure != nil && showing.asking == nil },
                                    set: { if !$0 { showing.failure = nil } })) {
            Button(L("stored.ok", "OK"), role: .cancel) {}
        } message: {
            Text(showing.failure?.detail ?? "")
        }
        .sheet(item: $sharedPeer) { peer in
            if let center = MacDrop.center { SharedItems(center: center, device: peer) }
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
            onShowCode: host.isRunning ? onAdd : nil,
            onShare: { model.place = .thisMac },
            onAddress: onAdd
        )
    }

    private var showsBanners: Bool {
        host.needsPermissions
            || model.pairingNotice != nil
            || !model.staleMyDevices.isEmpty
            || (!probe.hasSeenHint("first_drop") && !model.cards.filter(\.isKnown).isEmpty)
    }

    @ViewBuilder
    private var banners: some View {
        if host.needsPermissions {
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
                        // Pictures only exist for the person's own devices, so each
                        // section has one card size and the rows line up.
                        DeviceCardView(card: card, compact: !card.isMine,
                                       preview: model.previewImages[card.id],
                                       justAdded: model.justAdded == card.id,
                                       aimedAt: dropTarget == card.id,
                                       connectedNow: isConnectedNow(card)) {
                            model.activate(card)
                        }
                        .onHover { model.hover(card, inside: $0) }
                        .onDisappear { model.hover(card, inside: false) }
                        .onDrop(of: MacDrop.dragged, isTargeted: aim(at: card)) { MacDrop.take($0, for: card) }
                        .overlay(alignment: .bottomTrailing) {
                            if card.isKnown { options(for: card) }
                        }
                        .swipeActions(edge: .leading) {
                            if card.isKnown { sendActions(for: card).tint(Color.oynaAccent) }
                        }
                        .swipeActions(allowsFullSwipe: false) {
                            if card.isKnown { removeActions(for: card) }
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

    /// The visible ⋯, with the same list as a right-click.
    private func options(for card: DeviceCard) -> some View {
        Menu { menu(for: card) } label: {
            Image(systemName: "ellipsis")
                .frame(width: 32, height: 32)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(L("card.more", "More options"))
        .accessibilityLabel(LF("card.options_for", "Options for %@", card.displayName))
        .padding(.trailing, 10)
        .padding(.bottom, card.isMine ? 16 : 20)
    }

    /// One order everywhere: Open, Wake, Send files, Show my screen here, Rename, Access, Remove (§4).
    @ViewBuilder
    private func menu(for card: DeviceCard) -> some View {
        if !card.isFilesOnly {
            Button(card.isKnown ? L("card.menu_open", "Open") : L("card.menu_add", "Add")) {
                model.activate(card)
            }
        }
        if card.isMine && card.isNearby && !card.isFilesOnly && !card.opensThisMacOnly && !card.isLoginWindow {
            Button("Listen here") { model.listen(card) }.disabled(model.openCardID != nil)
        }
        if let center = MacDrop.center, let device = MacDrop.device(for: card) {
            if card.isMine { Button("sharebox.shared") { sharedPeer = device } }
            DeviceActions(center: center, device: device)
        }
        if card.stored?.canWake == true && !card.isNearby && card.phase != .waking {
            Button(L("card.menu_wake", "Wake")) { model.wake(card) }
        }
        if card.isKnown {
            sendActions(for: card)
            Divider()
            if let stored = card.stored {
                Button(L("devices.rename", "Rename…")) { renamingDevice = stored }
                Button(L("devices.manage", "Access…")) { managingDevice = stored }
                Divider()
                Button(L("card.menu_remove", "Remove…"), role: .destructive) { pendingRemove = stored }
            } else {
                Button(L("card.menu_forget", "Remove from This List")) { model.forget(card) }
            }
        }
        if DeveloperMode.showsDetails {
            Divider()
            Text("\(card.host):\(card.port) · \(card.role)")
        }
    }

    /// Also behind a swipe to the right.
    @ViewBuilder
    private func sendActions(for card: DeviceCard) -> some View {
        Button { model.activate(card, sendingFiles: true) } label: {
            Label(L("card.menu_send_files", "Send Files…"), systemImage: "square.and.arrow.up")
        }
        if let device = MacDrop.screen(for: card) {
            Button { showing.show(host, on: device) } label: {
                Label(L("card.menu_show_here", "Show My Screen Here"), systemImage: "rectangle.on.rectangle")
            }
        }
    }

    /// Behind a swipe to the left. A paired device is asked about first.
    @ViewBuilder
    private func removeActions(for card: DeviceCard) -> some View {
        Button {
            if let stored = card.stored { pendingRemove = stored } else { model.forget(card) }
        } label: {
            Label(L("card.menu_remove", "Remove…"), systemImage: "trash")
        }
        .tint(.red)
        if let stored = card.stored {
            Button { renamingDevice = stored } label: {
                Label(L("devices.rename", "Rename…"), systemImage: "pencil")
            }
            .tint(.gray)
        }
    }
}

private extension View {
    /// Two fingers sideways on a card show its actions. Older macOS has ⋯ and right-click.
    @ViewBuilder
    func swipesCards() -> some View {
        #if compiler(>=6.4) // Xcode 27; GitHub's Macs still build with Xcode 26.
        if #available(macOS 27.0, *) { swipeActionsContainer() } else { self }
        #else
        self
        #endif
    }
}

/// Row/card details sheet for Saved and My Devices actions (task 27).
struct DeviceManageSheet: View {
    let initialDevice: TrustedDevice
    @ObservedObject var model: ViewerModel
    let onDismiss: () -> Void

    @State private var universal: Bool?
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

                if device.tier == .mine, let center = MacDrop.center {
                    Section {
                        Toggle(L("devices.universal", "Universal clipboard"), isOn: Binding(
                            get: { universal ?? false },
                            set: { on in
                                do {
                                    try center.setUniversalClipboard(device.publicKey, on: on)
                                    universal = on
                                } catch {
                                    model.deviceActionError = "\(error)"
                                }
                            }
                        ))
                        .disabled(universal == nil)
                        .onAppear {
                            do {
                                universal = try center.universalClipboard(device.publicKey)
                            } catch {
                                model.deviceActionError = "\(error)"
                            }
                        }
                    } footer: {
                        Text(L("devices.universal_hint", "With Receiving on, copied text replaces this computer’s clipboard at once and may stay in its history. Oyna can’t recognise passwords without a privacy mark."))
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
        .frame(width: 440, height: 430)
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
    @State private var spokenBattery = ""
    let card: DeviceCard
    var compact = false
    /// The last still picture of this device's screen, for the person's own devices.
    var preview: NSImage? = nil
    let justAdded: Bool
    /// A photo is held over it.
    var aimedAt = false
    /// It has a session open on this Mac right now (a phone using this Mac).
    var connectedNow: Bool = false
    let onOpen: () -> Void
    @State private var pointed = false
    private var hovering: Bool { pointed || aimedAt }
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
            .clipShape(RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous)
                    .strokeBorder(hovering ? Color.oynaAccent : Color.primary.opacity(0.1), lineWidth: 1)
            }
            .shadow(color: .black.opacity(hovering ? 0.18 : 0.08), radius: hovering ? 14 : 6, y: hovering ? 6 : 2)
            .scaleEffect(hovering && !reduceMotion ? 1.015 : 1)
            .overlay {
                RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous)
                    .strokeBorder(Color.oynaAccent, lineWidth: 3)
                    .opacity(bloomRing)
            }
            .scaleEffect(bloomScale)
            .opacity(card.isKnown && !card.isNearby && !card.direct ? 0.85 : 1)
        }
        .buttonStyle(.plain)
        .onHover { inside in
            withAnimation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion)) { pointed = inside }
        }
        // The card is usually already on screen as a nearby card, so the
        // Bloom starts on the change, not only on appear.
        .onAppear { if justAdded { playBloom() } }
        .onChange(of: justAdded) { added in if added { playBloom() } }
        .accessibilityElement(children: .ignore)
        .accessibilityAction { onOpen() }
        .accessibilityLabel(card.displayName)
        .accessibilityValue(statusText + spokenBattery)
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
                HStack {
                    Text(card.displayName).font(.headline).lineLimit(2)
                    if card.isMine, let key = card.stored?.publicKey, let center = MacDrop.center {
                        DeviceBattery(center: center, key: key, spoken: $spokenBattery).id(key)
                    }
                }
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    Circle().fill(statusDotColor).frame(width: 7, height: 7)
                    Text(statusText).font(.callout).foregroundStyle(statusColor).lineLimit(2)
                }
            }
            Spacer(minLength: 0)
            if card.isKnown {
                // The ⋯ menu sits here, over the card, so it is its own button.
                Color.clear.frame(width: 28, height: 28)
            } else if !card.isLoginWindow {
                Text(L("card.menu_add", "Add"))
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(Color.oynaAccent)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 6)
                    .background(Color.oynaAccent.opacity(0.1), in: Capsule())
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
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
}

/// No devices yet: say what to do and keep watching (F1 step 2).
struct EmptyDevicesView: View {
    let looking: Bool
    /// Shows the code a phone scans; nil while this Mac is not shared.
    let onShowCode: (() -> Void)?
    /// Goes to the sharing switch.
    let onShare: () -> Void
    let onAddress: () -> Void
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
            Group {
                if let onShowCode {
                    Button(action: onShowCode) {
                        Label(L("devices.show_code", "Show a code"), systemImage: "qrcode")
                    }
                } else {
                    Button(L("devices.share_first", "Share this Mac…"), action: onShare)
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            .tint(Color.oynaAccent)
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
            Button(L("devices.by_address", "Open by address…"), action: onAddress)
                .buttonStyle(.link)
                .font(.callout)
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

/// "This device" on the Mac: one sharing switch, who is watching, and what each
/// of your devices may do here.
struct ThisMacView: View {
    @ObservedObject var host: HostModel
    @ObservedObject var probe: PermissionProbe
    @ObservedObject var model: ViewerModel
    @State private var managing: TrustedDevice?
    @State private var showsHistory = false

    var body: some View {
        Form {
            Section {
                Toggle(isOn: Binding(get: { host.isRunning }, set: { $0 ? host.start() : host.stop() })) {
                    HStack(spacing: 12) {
                        Image(systemName: "laptopcomputer")
                            .font(.title)
                            .foregroundStyle(Color.oynaAccent)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("this_mac.share", "Share this Mac"))
                                .font(.headline)
                            Text(host.sharingLine)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.vertical, 4)
                }
                .toggleStyle(.switch)
                .tint(.oynaAccent)
            }
            if let center = MacDrop.center { ReceivingRow(center: center) }
            // Controlled-LAN prototype. Never launch an origin supplied by a peer.
            if let value = ProcessInfo.processInfo.environment["OYNA_WATCH_HOST_PORT"],
               let port = UInt16(value), port >= 1024,
               let controls = URL(string: "http://127.0.0.1:\(port)/") {
                Link(destination: controls) {
                    Label(L("watch.browser", "Watch in a browser"), systemImage: "safari")
                }
            }
            Toggle(L("quick.marks", "Show marks from controllers"), isOn: $host.showMarks)
            if !host.screenRecordingGranted || !host.accessibilityGranted {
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
            devices(L("devices.section_mine", "My Devices"), model.myDevices)
            devices(L("devices.section_saved", "Saved"), model.savedDevices)
            Section {
                OpensRow(title: L("history.title", "Recent Sessions"), symbol: "clock.arrow.circlepath") {
                    showsHistory = true
                }
            }
        }
        .formStyle(.grouped)
        .onAppear {
            host.refreshPermissions()
            model.refreshStoredDevices()
        }
        .sheet(item: $managing) { device in
            DeviceManageSheet(device: device, model: model, onDismiss: { managing = nil })
        }
        .sheet(isPresented: $showsHistory) { SessionHistoryView() }
    }

    @ViewBuilder
    private func devices(_ title: String, _ list: [TrustedDevice]) -> some View {
        if !list.isEmpty {
            Section(title) {
                ForEach(list) { device in
                    OpensRow(title: device.displayName, detail: allowed(device), symbol: "desktopcomputer") {
                        managing = device
                    }
                }
            }
        }
    }

    /// What the device may do here, in the words of its Access sheet.
    private func allowed(_ device: TrustedDevice) -> String {
        [device.accessLabel,
         device.canClipboard ? L("devices.clipboard", "Clipboard") : nil,
         device.canFiles ? L("devices.files", "Files") : nil,
         device.askEachTime ? L("devices.ask_each_time", "Ask me each time") : nil]
            .compactMap { $0 }.joined(separator: " · ")
    }
}

/// A form row that opens something: name, optional detail, chevron.
struct OpensRow: View {
    let title: String
    var detail: String?
    var symbol: String?
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                if let symbol {
                    Image(systemName: symbol)
                        .frame(width: 22)
                        .foregroundStyle(Color.oynaAccent)
                        .accessibilityHidden(true)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                    if let detail { Text(detail).font(.caption).foregroundStyle(.secondary) }
                }
                Spacer()
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.tertiary)
                    .accessibilityHidden(true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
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
                Text(groupedPairingDigits(prompt.digits))
                    .font(OynaFont.digits(size: 52))
                    .tracking(4).lineLimit(1).minimumScaleFactor(0.65)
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

/// Every way to add or reach a device, behind the one button on Devices (§4).
struct AddDeviceSheet: View {
    private enum Step { case choose, help, address }

    @ObservedObject var model: ViewerModel
    @ObservedObject var host: HostModel
    /// False when this Mac only views other screens, so it has no code to show.
    @State private var step = Step.choose

    private var nearby: [DeviceCard] { model.cards.filter { !$0.isKnown && !$0.isLoginWindow } }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text(title).font(OynaFont.title2)
                Spacer()
                if step == .choose {
                    Button(L("devices.done", "Done")) { model.adding = false }
                        .keyboardShortcut(.cancelAction)
                }
            }
            switch step {
            case .choose:
                HStack(alignment: .top, spacing: 26) {
                    AddCodeView(host: host) { model.adding = false; model.place = .thisMac }
                    VStack(alignment: .leading, spacing: 16) {
                        nearbyList(action: L("card.menu_add", "Add")) { model.activate($0) }
                        group(L("add.other_ways", "Other ways")) {
                            OpensRow(title: L("add.help_once", "Help someone once"),
                                     detail: L("add.help_once_detail", "View only, after they allow it"),
                                     symbol: "person.2") { step = .help }
                            Divider()
                            OpensRow(title: L("devices.by_address", "Open by address"), symbol: "network") { step = .address }
                        }
                    }
                }
            case .help:
                Text(L("add.help_once_detail", "View only, after they allow it")).foregroundStyle(.secondary)
                nearbyList(action: L("card.menu_open", "Open")) { model.connect($0, oneOff: true) }
                AddressForm(showsCode: false) { address, _ in
                    model.adding = false
                    model.connect(address: address, pinnedCode: "", oneOff: true)
                } onCancel: { step = .choose }
            case .address:
                AddressForm { address, code in
                    model.adding = false
                    model.connect(address: address, pinnedCode: code)
                } onCancel: { step = .choose }
            }
        }
        .padding(24)
        .frame(width: step == .choose ? 640 : 420)
    }

    private var title: String {
        switch step {
        case .choose: return L("add.title", "Add a device")
        case .help: return L("add.help_once", "Help someone once")
        case .address: return L("devices.by_address", "Open by address")
        }
    }

    private func nearbyList(action: String, pick: @escaping (DeviceCard) -> Void) -> some View {
        group(L("devices.nearby", "Nearby")) {
            if nearby.isEmpty {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(L("devices.looking", "Looking nearby…")).foregroundStyle(.secondary)
                }
            }
            ForEach(nearby) { card in
                HStack(spacing: 10) {
                    Image(systemName: card.symbolName)
                        .frame(width: 22)
                        .foregroundStyle(Color.oynaAccent)
                        .accessibilityHidden(true)
                    Text(card.displayName).lineLimit(1)
                    Spacer()
                    Button(action) {
                        model.adding = false
                        pick(card)
                    }
                    .accessibilityLabel("\(action), \(card.displayName)")
                }
                if card.id != nearby.last?.id { Divider() }
            }
        }
    }

    private func group<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.headline).foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 10, content: content)
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 10))
        }
    }
}

/// The code a phone or tablet scans to add this Mac. It works while it is on
/// screen, for two minutes at most.
struct AddCodeView: View {
    @ObservedObject var host: HostModel
    let onShare: () -> Void
    @State private var qr: QrModules?
    @State private var expiresAt = Date.distantPast
    @State private var problem: String?
    @State private var starting = false

    var body: some View {
        VStack(spacing: 12) {
            if let qr {
                QrCodeView(matrix: qr).frame(width: 180, height: 180)
                caption(L("add.scan_caption", "Scan this with Oyna on your phone or tablet"))
            } else if host.isRunning {
                Button(action: open) {
                    Text(L("devices.show_code", "Show a code"))
                        .multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let problem { caption(problem) }
            } else {
                Button(L("devices.share_first", "Share this Mac…"), action: onShare)
                caption(L("this_mac.add_device_off", "Turn on “Share this Mac” first, then add a device."))
            }
        }
        .frame(width: 200)
        .frame(minHeight: 230)
        .onAppear { if host.isRunning { open() } }
        .onDisappear { host.closeOffer() }
        .onReceive(Timer.publish(every: 1, on: .main, in: .common).autoconnect()) { _ in tick() }
    }

    private func caption(_ text: String) -> some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func open() {
        do {
            expiresAt = try host.openOffer()
            problem = nil
            starting = false
            tick()
        } catch RustEngine.EngineError.starting {
            starting = true
        } catch {
            starting = false
            log("app: pairing offer failed: \(error)")
            problem = L("alert.pairing_failed", "Could not start pairing")
        }
    }

    private func tick() {
        // Sharing was just turned on and the host is not up yet: ask again.
        if starting { return open() }
        let live = Date() < expiresAt && host.isRunning
        let latest = live ? host.offerQr() : nil
        if qr != nil && !live { host.closeOffer() }
        if latest != qr { qr = latest }
    }
}

/// An address discovery cannot see (N6).
struct AddressForm: View {
    var showsCode = true
    let onOpen: (String, String) -> Void
    let onCancel: () -> Void
    @State private var address = ""
    @State private var code = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L("address.field", "Address")).font(.headline)
            TextField("192.168.1.10:5901", text: $address)
                .accessibilityLabel(L("address.field", "Address"))
            if showsCode {
                SecureField(L("address.code", "Long code (older devices only)"), text: $code)
                    .padding(.bottom, 4)
            }
            HStack {
                Spacer()
                Button(L("onboarding.back", "Back"), action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button(L("address.open", "Open")) { onOpen(address, code) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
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
    var settings: (() -> SettingsView)?
    var onFixPermissions: () -> Void = {}

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        guard let host, let probe, let settings else { return }
        let root = DevicesView(
            model: model,
            host: host,
            probe: probe,
            settings: settings,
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
