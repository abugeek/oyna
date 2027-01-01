import OynaDrop
import QuartzCore
import OynaStreamCore
import PhotosUI
import SwiftUI
import UIKit

/// The home of the app (§4): Devices, This device and Settings, the same
/// three places on every platform. The tab bar on iPhone becomes a glass
/// sidebar on iPad, which also lists the known devices to open.
struct DevicesHome: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore

    private enum Page { case devices, thisDevice, settings }
    @State private var page = Page.devices
    /// A device tapped in the sidebar, for the Devices page to open.
    @State private var requestedID: String?

    var body: some View {
        TabView(selection: $page) {
            Tab("Devices", systemImage: "rectangle.on.rectangle", value: .devices) {
                NavigationStack {
                    DevicesPage(session: session, onboarding: onboarding, requestedID: $requestedID)
                }
            }
            Tab(UIDevice.current.userInterfaceIdiom == .pad ? LocalizedStringKey("This iPad") : LocalizedStringKey("This iPhone"),
                systemImage: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone", value: .thisDevice) {
                NavigationStack { ThisDevicePage(session: session, onboarding: onboarding) }
            }
            Tab("Settings", systemImage: "gearshape", value: .settings) {
                SettingsSheet(session: session, onboarding: onboarding, isTab: true)
            }
        }
        .tabViewStyle(.sidebarAdaptable)
        .tabBarMinimizeBehavior(.onScrollDown)
        .tabViewSidebarFooter {
            SidebarDevices(session: session) { id in
                page = .devices
                requestedID = id
            }
        }
    }
}

/// The known devices under the sidebar's pages; a tap opens one.
private struct SidebarDevices: View {
    let session: ClientSession
    let open: (String) -> Void
    @State private var trust = DeviceTrust()

    var body: some View {
        let known = DeviceCardModel.all(in: session, trust: trust).filter(\.isKnown)
        VStack(alignment: .leading, spacing: 4) {
            section("My Devices", known.filter(\.isMine))
            section("Saved", known.filter { !$0.isMine })
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onChange(of: session.deviceRefreshToken, initial: true) { trust = .load() }
    }

    @ViewBuilder private func section(_ title: LocalizedStringKey, _ cards: [DeviceCardModel]) -> some View {
        if !cards.isEmpty {
            Text(title).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary).padding(.top, 12)
                .accessibilityAddTraits(.isHeader)
            ForEach(cards) { card in
                Button { open(card.id) } label: {
                    Label { Text(card.name).lineLimit(1) } icon: {
                        Image(systemName: card.symbol).foregroundStyle(Color.oynaAccent)
                    }
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .hoverEffect()
                .accessibilityValue(Text(card.statusLine))
                .accessibilityHint(Text("Opens this device"))
                .accessibilityIdentifier("sidebarDevice")
            }
        }
    }
}

/// What the device store knows about the paired devices.
struct DeviceTrust {
    var byKey: [Data: TrustedDevice] = [:]
    var mine: Set<Data> = []

    static func load() -> DeviceTrust {
        let all = (try? CoreDevice.shared.core.trustedDevices()) ?? []
        let my = (try? CoreDevice.shared.myDevices()) ?? []
        return DeviceTrust(byKey: Dictionary(all.map { ($0.publicKey, $0) }, uniquingKeysWith: { first, _ in first }),
                           mine: Set(my.map(\.publicKey)))
    }
}

/// One card on the Devices page.
struct DeviceCardModel: Identifiable {
    enum Kind {
        case saved(SavedHost, isMine: Bool)
        case trustedNearby(DiscoveredHost)
        case nearby(DiscoveredHost)
        /// One of My Devices that takes files but can't be opened, such as another iPhone.
        case filesOnly
    }

    let id: String
    let name: String
    let kind: Kind
    let isNearby: Bool
    let isLoginWindow: Bool
    /// The paired device's own record, when there is one.
    var device: TrustedDevice? = nil
    /// When a session to it last opened.
    var lastUsed: Date? = nil

    /// A paired machine that is out of sight but told us how to wake it.
    var canWake: Bool { isKnown && !isNearby && device?.canWake == true }

    // A manually entered endpoint need not advertise over Bonjour.
    var canOpenDirectly: Bool {
        guard case .saved(let host, _) = kind else { return false }
        return host.settings.serviceName == nil && host.settings.paired && host.settings.isValid
    }

    var isKnown: Bool {
        if case .nearby = kind { return false }
        return true
    }

    var isMine: Bool {
        switch kind {
        case .saved(_, let isMine): return isMine
        case .trustedNearby(let host): return host.resolvedKind == .personal
        case .nearby: return false
        case .filesOnly: return true
        }
    }

    /// Its one action is sending files.
    var isFilesOnly: Bool {
        if case .filesOnly = kind { return true }
        return false
    }

    var statusLine: LocalizedStringKey {
        if isLoginWindow { return "At the login window" }
        switch kind {
        case .nearby: return "Tap to add"
        case .filesOnly: return "Ready for files"
        case .saved, .trustedNearby:
            if isNearby { return "Ready" }
            if canOpenDirectly { return "Saved address" }
            return canWake ? "Asleep · Tap to wake" : "Not seen nearby"
        }
    }

    /// "Last used today", "yesterday", "3 days ago" or a date; nil when never.
    var lastUsedLine: String? {
        guard let lastUsed else { return nil }
        let calendar = Calendar.current
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: lastUsed),
                                           to: calendar.startOfDay(for: .now)).day ?? 0
        switch days {
        case ...0: return String(localized: "Last used today")
        case 1: return String(localized: "Last used yesterday")
        case 2..<7: return String(localized: "Last used \(days) days ago")
        default: return String(localized: "Last used \(lastUsed.formatted(.dateTime.month(.abbreviated).day()))")
        }
    }

    /// Saved devices first, reachable and recent ones on top, then the rest nearby.
    @MainActor static func all(in session: ClientSession, trust: DeviceTrust) -> [DeviceCardModel] {
        let nearby = session.discovery.hosts
        var result: [DeviceCardModel] = []
        var usedDiscovery = Set<String>()
        for host in session.library.hosts {
            let match = nearby.first {
                $0.serviceName == host.settings.serviceName
                    || $0.resolvedName == host.name
                    || (host.publicKey != nil && $0.resolvedKey == host.publicKey)
            }
            if let match { usedDiscovery.insert(match.id) }
            let resolvedIsMine = (host.publicKey.map { trust.mine.contains($0) } ?? false)
                || (match?.resolvedKind == .personal)
            let device = host.publicKey.flatMap { trust.byKey[$0] }
            let displayName = device?.nickname ?? match?.resolvedName ?? host.name
            result.append(DeviceCardModel(id: host.id.uuidString, name: displayName,
                                          kind: .saved(host, isMine: resolvedIsMine),
                                          isNearby: match != nil,
                                          isLoginWindow: match?.advertisement.isLoginWindow ?? false,
                                          device: device,
                                          lastUsed: host.lastUsed))
        }
        // Prefer a reachable device, then the most recently used one.
        result = result.enumerated().sorted { a, b in
            if a.element.isNearby != b.element.isNearby { return a.element.isNearby }
            let left = a.element.lastUsed ?? .distantPast, right = b.element.lastUsed ?? .distantPast
            return left != right ? left > right : a.offset < b.offset
        }.map(\.element)
        // One Mac saved by name and by address is one card while it is here. Out
        // of reach the address may still open it, so then both stay.
        var here = Set<Data>()
        result.removeAll { card in
            guard card.isNearby, case .saved(let host, _) = card.kind, let key = host.publicKey else { return false }
            return !here.insert(key).inserted
        }
        for host in nearby where !usedDiscovery.contains(host.id) {
            let device = host.resolvedKey.flatMap { trust.byKey[$0] }
            result.append(DeviceCardModel(id: host.id, name: device?.nickname ?? host.displayName,
                                          kind: host.paired ? .trustedNearby(host) : .nearby(host),
                                          isNearby: true, isLoginWindow: host.advertisement.isLoginWindow,
                                          device: device))
        }
        let shown = Set(result.compactMap(\.device?.publicKey))
        for ready in PhoneDrop.center.nearby where !shown.contains(ready.key) {
            result.append(DeviceCardModel(id: "drop." + ready.key.base64EncodedString(), name: ready.name, kind: .filesOnly,
                                          isNearby: true, isLoginWindow: false, device: trust.byKey[ready.key]))
        }
        return result
    }

    var symbol: String {
        if isLoginWindow { return "lock.display" }
        let lower = name.lowercased()
        // A paired device says what it is; only the rest are guessed from the name.
        switch device?.platform {
        case .ios: return lower.contains("ipad") ? "ipad" : "iphone"
        case .android: return lower.contains("tab") ? "ipad" : "iphone"
        case .macOs, .windows, .linux:
            let laptop = ["macbook", "laptop", "notebook", "thinkpad", "xps", "zenbook"].contains { lower.contains($0) }
            return laptop ? "laptopcomputer" : "desktopcomputer"
        default: break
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

struct DevicesPage: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore
    @Binding var requestedID: String?
    @State private var notSharingCard: DeviceCardModel?
    @State private var adds = false
    @State private var renaming: DeviceCardModel?
    @State private var nickname = ""
    @State private var accessCard: DeviceCardModel?
    @State private var sharedPeer: DropDevice?
    @State private var removing: DeviceCardModel?
    @State private var openingID: String?
    @State private var bloomID: String?
    @State private var trust = DeviceTrust()
    @State private var wakingID: String?
    @ObservedObject private var clipboard = PhoneDrop.clipboard
    @State private var actionMessage: String?
    @State private var staleDevices: [TrustedDevice] = []
    @State private var actionError: String?
    /// Live pictures of the person's own nearby devices (wire command 30).
    @State private var previews = CardPreviews()
    @ObservedObject private var drop = PhoneDrop.center
    @State private var dropTarget: DropDevice?
    @State private var picksPhoto = false
    @State private var pickedPhoto: PhotosPickerItem?
    @State private var getsPhoto = false
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL

    private var cards: [DeviceCardModel] { DeviceCardModel.all(in: session, trust: trust) }

    private var visibleStaleDevices: [TrustedDevice] {
        staleDevices.filter { !onboarding.isStaleDeviceSnoozed($0.publicKey) }
    }

    private var columns: [GridItem] {
        [GridItem(.adaptive(minimum: sizeClass == .regular ? 320 : 220), spacing: 14)]
    }

    // In three parts: as one expression it is too long for the compiler.
    @ViewBuilder private var page: some View {
        let all = cards
        let knownMine = all.filter { $0.isKnown && $0.isMine }
        let knownSaved = all.filter { $0.isKnown && !$0.isMine }
        let nearbyCards = all.filter { !$0.isKnown }
        let featured = all.first { $0.isKnown && $0.isNearby && !$0.isLoginWindow }
            ?? knownMine.first ?? knownSaved.first

        Group {
            if all.isEmpty && visibleStaleDevices.isEmpty && session.tierMismatchNotice == nil
                && session.discovery.localNetworkPermission != .denied {
                EmptyDevicesView { adds = true }
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 20) {
                        bannersView()
                        if all.isEmpty {
                            EmptyDevicesView(canDiscover: session.discovery.localNetworkPermission != .denied) { adds = true }
                                .frame(maxWidth: .infinity)
                                .padding(.top, 24)
                        } else {
                            section("My Devices", knownMine, featuredID: featured?.id)
                            section("Saved", knownSaved, featuredID: featured?.id)
                            section("Nearby", nearbyCards)
                            if !knownMine.isEmpty || !knownSaved.isEmpty { trustHint }
                        }
                    }
                    .padding()
                }
                .swipeActionsContainer()
            }
        }
        .safeAreaInset(edge: .bottom) {
            if let name = session.listeningName {
                HStack {
                    Label(name, systemImage: "headphones").lineLimit(1)
                    Spacer()
                    Button("Stop listening") { session.disconnect() }
                }
                .padding().background(.regularMaterial)
            } else if session.isConnecting {
                HStack(spacing: 12) {
                    ProgressView()
                    VStack(alignment: .leading, spacing: 2) {
                        Text(session.deviceName).font(.headline).lineLimit(1)
                        Text(session.status).font(.caption).foregroundStyle(.secondary).lineLimit(3)
                    }
                    Spacer()
                    Button("Cancel", role: .cancel) { session.disconnect() }
                }
                .padding().glassEffect(.regular, in: .capsule).padding(.horizontal)
            } else if getsPhoto {
                HStack(spacing: 12) {
                    ProgressView()
                    Text("Getting the photo…").font(.headline)
                }
                .padding().glassEffect(.regular, in: .capsule).padding(.horizontal)
            }
        }
        .photosPicker(isPresented: $picksPhoto, selection: $pickedPhoto, matching: .images, preferredItemEncoding: .current)
        .onChange(of: pickedPhoto) { sendPickedPhoto() }
        .navigationTitle("Devices")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Add a device", systemImage: "plus") { adds = true }
                    .accessibilityIdentifier("addDevice")
            }
        }
        .sheet(isPresented: $adds) {
            AddDeviceSheet(session: session, nearby: nearbyCards, add: open)
        }
        .sheet(item: $sharedPeer) { SharedItems(center: drop, device: $0) }
        .sheet(item: $accessCard) { card in
            NavigationStack {
                if let key = card.device?.publicKey {
                    DeviceAccessView(session: session, key: key)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) { Button("Done") { accessCard = nil } }
                        }
                }
            }
        }
    }

    private var pageWithAlerts: some View {
        page
        .alert("Rename on this device", isPresented: Binding(
            get: { renaming != nil },
            set: { if !$0 { renaming = nil } }
        ), presenting: renaming) { card in
            TextField("Nickname", text: $nickname)
            Button("Cancel", role: .cancel) {}
            Button("Save") { rename(card) }
        } message: { _ in
            Text("Only this device shows this nickname.")
        }
        .alert("Remove \(removing?.name ?? "")?", isPresented: Binding(
            get: { removing != nil },
            set: { if !$0 { removing = nil } }
        ), presenting: removing) { card in
            Button("Cancel", role: .cancel) {}
            Button("Remove", role: .destructive) { remove(card) }
        } message: { card in
            Text(card.isMine ? "Removes it from all your devices" : "You'll need to add it again to open it.")
        }
        .alert(actionMessage ?? "", isPresented: Binding(
            get: { actionMessage != nil },
            set: { if !$0 { actionMessage = nil } }
        )) {
            Button("OK", role: .cancel) {}
        }
        .alert("Couldn't update devices", isPresented: Binding(
            get: { actionError != nil },
            set: { if !$0 { actionError = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(actionError ?? "")
        }
        .alert(
            notSharingCard?.name ?? "",
            isPresented: Binding(
                get: { notSharingCard != nil },
                set: { if !$0 { notSharingCard = nil } }
            ),
            presenting: notSharingCard
        ) { card in
            Button("OK", role: .cancel) {}
            Button("Try anyway") { startOpening(card) }
        } message: { card in
            Text("\(card.name) isn't sharing right now. Turn on sharing on \(card.name) to connect.")
        }
    }

    var body: some View {
        pageWithAlerts
        .onChange(of: session.isConnecting) { if !session.isConnecting { openingID = nil } }
        .onChange(of: session.pairedCount) { bloomID = openingID }
        .onChange(of: session.deviceRefreshToken) { reloadCoreState() }
        .onChange(of: requestedID, initial: true) { openRequested() }
        .onChange(of: scenePhase) {
            if scenePhase == .active {
                reloadCoreState()
            }
        }
        .task {
            reloadCoreState()
        }
        .task {
            // Each card is asked at most every 30 s; this only looks for cards that are due.
            while !Task.isCancelled {
                previews.refresh(cards, busy: session.isConnected || session.isConnecting)
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    @ViewBuilder
    private func bannersView() -> some View {
        if let mismatch = session.tierMismatchNotice {
            NoticeBanner(
                icon: "info.circle.fill",
                tint: .orange,
                message: mismatch,
                primaryTitle: "OK",
                primaryAction: { session.tierMismatchNotice = nil }
            )
        }

        if session.discovery.localNetworkPermission == .denied {
            NoticeBanner(
                icon: "exclamationmark.triangle.fill",
                tint: .orange,
                message: String(localized: "Local Network is off for Oyna, so it can't find or connect to your devices. Turn it on in Settings."),
                primaryTitle: "Open Settings",
                primaryAction: {
                    if let url = URL(string: UIApplication.openSettingsURLString) {
                        openURL(url)
                    }
                }
            )
        }

        let stale = visibleStaleDevices
        if !stale.isEmpty {
            let names = stale.map(\.displayName).joined(separator: ", ")
            StaleDevicesBanner(
                message: String(localized: "Not seen in 90 days: \(names). Still yours?"),
                onKeep: {
                    onboarding.snoozeStaleDevices(stale.map(\.publicKey))
                },
                onRemove: {
                    removeStaleDevices(stale)
                }
            )
        }

    }

    @ViewBuilder
    private var trustHint: some View {
        if session.tierMismatchNotice == nil && !onboarding.hasSeenHint("first_devices_tiers") {
            NoticeBanner(
                icon: "lightbulb.fill",
                tint: Color.oynaAccent,
                message: String(localized: "Tip: Devices you save stay one-to-one. Answer \"Yes, it's mine\" when pairing to add to My Devices."),
                primaryTitle: "Got it",
                primaryAction: { onboarding.markHintSeen("first_devices_tiers") }
            )
        }
    }

    @ViewBuilder
    private func section(_ title: LocalizedStringKey, _ cards: [DeviceCardModel], featuredID: String? = nil) -> some View {
        if !cards.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Text(title).font(.headline).foregroundStyle(.secondary)
                LazyVGrid(columns: columns, spacing: 16) {
                    ForEach(cards) { card in
                        DeviceCardView(card: card,
                                       // A wide window has room for every known device's picture.
                                       compact: sizeClass == .regular ? !card.isKnown : card.id != featuredID,
                                       pictureHeight: sizeClass == .regular ? 200 : 144,
                                       opening: openingID == card.id && session.isConnecting,
                                       waking: wakingID == card.id,
                                       preview: previews.images[card.id],
                                       bloom: bloomID == card.id ? session.pairedCount : 0) {
                            open(card)
                        }
                        .contextMenu {
                            options(card)
                        } preview: {
                            DeviceCardView(card: card, opening: false, waking: false,
                                           preview: previews.images[card.id], bloom: 0) {}
                                .frame(width: 300)
                        }
                        .overlay(alignment: .bottomTrailing) {
                            if card.isKnown {
                                Menu { options(card) } label: {
                                    Image(systemName: "ellipsis")
                                        .font(.body.weight(.semibold))
                                        .frame(width: 44, height: 44)
                                        .contentShape(Rectangle())
                                }
                                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .tint(.secondary)
                                .padding(16)
                                .accessibilityLabel("Options for \(card.name)")
                                .accessibilityIdentifier("deviceOptions")
                            }
                        }
                        // Last, so ⋯ slides with its card.
                        .swipeActions(edge: .leading) {
                            if card.isKnown { sendActions(card).tint(Color.oynaAccent) }
                        }
                        // Removing asks first, so the card must not leave with the swipe.
                        .swipeActions(allowsFullSwipe: false) {
                            if card.isKnown {
                                Button("Remove", systemImage: "trash") { removing = card }.tint(.red)
                                if card.device != nil { renameAction(card).tint(.gray) }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The same list behind ⋯ and touch and hold, in the shared order (§4).
    @ViewBuilder
    private func options(_ card: DeviceCardModel) -> some View {
        if !card.isFilesOnly {
            Button(card.isKnown ? "Open" : "Add", systemImage: card.isKnown ? "play.rectangle" : "plus") { open(card) }
        }
        if card.isMine, !card.isFilesOnly, !card.isLoginWindow, let key = card.device?.publicKey {
            Button("Listen here", systemImage: "headphones") {
                switch card.kind {
                case .saved(let host, _): session.selectHost(host)
                case .trustedNearby(let host): session.selectDiscovered(host)
                default: return
                }
                session.listen(to: card.name, key: key)
            }
        }
        if card.canWake {
            Button("Wake", systemImage: "power") { wake(card) }
        }
        if card.isKnown {
            sendActions(card)
            if card.isMine, let key = card.device?.publicKey, let age = clipboard.ages[key] {
                Button {
                    clipboard.paste(key) { copied in
                        actionMessage = copied
                            ? String(localized: "Copied here. Paste in your app.")
                            : String(localized: "Can't get this copy. Open Oyna on \(card.name) and copy again.")
                    }
                } label: {
                    Label("Paste from \(card.name)", systemImage: "doc.on.clipboard")
                    Text(ClipboardCopy.isJustNow(ageMs: age) ? LocalizedStringKey("just now") : "1 min ago")
                }
            }
            if card.device != nil {
                renameAction(card)
                Button("Access", systemImage: "slider.horizontal.3") { accessCard = card }
            }
            Button("Remove", systemImage: "trash", role: .destructive) { removing = card }
        }
    }

    /// Also behind a swipe to the right.
    @ViewBuilder
    private func sendActions(_ card: DeviceCardModel) -> some View {
        if let ready = dropDevice(card) {
            if drop.nearby.contains(ready) { Button("sharebox.shared") { sharedPeer = ready } }
            DeviceActions(center: drop, device: ready)
            Button("Send files", systemImage: "square.and.arrow.up") { pickPhoto(for: ready) }
        } else if card.isNearby || card.canOpenDirectly {
            Button("Send files", systemImage: "square.and.arrow.up") {
                guard !session.isConnecting, wakingID == nil else { return }
                startOpening(card)
                // Opening clears it, so it is set last.
                session.filesAfterOpening = true
            }
        }
        if let ready = drop.ready.first(where: { $0.key == card.device?.publicKey }) {
            Button("Show my screen here", systemImage: "rectangle.on.rectangle") { ScreenShare.shared.show(on: ready) }
        }
    }

    private func renameAction(_ card: DeviceCardModel) -> some View {
        Button("Rename", systemImage: "pencil") {
            nickname = card.device?.nickname ?? ""
            renaming = card
        }
    }

    private func rename(_ card: DeviceCardModel) {
        guard let key = card.device?.publicKey else { return }
        do { try session.rename(key, to: nickname) }
        catch { actionError = String(localized: "That nickname couldn't be saved. Try again.") }
    }

    private func remove(_ card: DeviceCardModel) {
        previews.forget(card.id)
        Task {
            do {
                if let device = card.device { try await session.removeDevice(device) }
                // An address that was never paired has no device record.
                if case .saved(let host, _) = card.kind, session.library.hosts.contains(where: { $0.id == host.id }) {
                    session.forgetHost(host)
                }
            } catch {
                actionError = String(localized: "That device couldn't be removed. Try again.")
            }
        }
    }

    /// One primary action per card: open a known device, add a nearby one.
    private func open(_ card: DeviceCardModel) {
        guard !session.isConnecting, wakingID == nil else { return }
        if card.isFilesOnly {
            if let ready = dropDevice(card) { pickPhoto(for: ready) }
            return
        }
        if card.canOpenDirectly {
            startOpening(card)
            return
        }
        if card.canWake {
            wake(card)
            return
        }
        if card.isKnown && !card.isNearby {
            notSharingCard = card
            return
        }
        startOpening(card)
    }

    private func startOpening(_ card: DeviceCardModel) {
        let tapped = CACurrentMediaTime()
        openingID = card.id
        switch card.kind {
        case .saved(let host, _):
            session.selectHost(host)
            session.connect(tapped: tapped)
        case .trustedNearby(let host):
            session.selectDiscovered(host)
            session.profileName = host.displayName
            session.connect(tapped: tapped)
        case .nearby(let host):
            session.selectDiscovered(host)
            session.pair()
        case .filesOnly: break
        }
    }

    // MARK: Drop

    private func dropDevice(_ card: DeviceCardModel) -> DropDevice? {
        drop.nearby.first { $0.key == card.device?.publicKey }
    }

    private func pickPhoto(for device: DropDevice) {
        dropTarget = device
        pickedPhoto = nil
        picksPhoto = true
    }

    private func sendPickedPhoto() {
        guard let item = pickedPhoto, let device = dropTarget else { return }
        // A photo that is only in iCloud has to come down first.
        getsPhoto = true
        Task {
            let photo = try? await item.loadTransferable(type: PickedPhoto.self)
            getsPhoto = false
            pickedPhoto = nil
            guard let photo else {
                actionError = String(localized: "That photo couldn't be opened. Try another one.")
                return
            }
            drop.send(photo.file, to: device)
        }
    }

    /// Sends a sleeping machine its magic packet, then opens it as soon as it
    /// shows up nearby, giving it 30 seconds.
    private func wake(_ card: DeviceCardModel) {
        guard let key = card.device?.publicKey, wakingID == nil else { return }
        wakingID = card.id
        Task {
            let sent = await Task.detached { (try? CoreDevice.shared.wake(publicKey: key)) != nil }.value
            guard sent else {
                wakingID = nil
                // iOS lets an app send the network-wide wake signal only once
                // Apple grants it the multicast networking permission. Until
                // the app is signed with it, sending fails here: say so plainly.
                actionMessage = String(localized: "This iPhone couldn't send the wake signal to \(card.name). iOS only lets Oyna do that once Apple grants it a network permission. For now, wake it from another of your devices or with its power button.")
                return
            }
            for _ in 0..<30 {
                try? await Task.sleep(for: .seconds(1))
                guard wakingID == card.id else { return }
                if let woken = cards.first(where: { $0.id == card.id && $0.isNearby }) {
                    wakingID = nil
                    startOpening(woken)
                    return
                }
            }
            wakingID = nil
            actionMessage = String(localized: "\(card.name) didn't wake. Check it's plugged in and on the same network.")
        }
    }

    private func reloadCoreState() {
        trust = .load()
        staleDevices = (try? CoreDevice.shared.staleMyDevices()) ?? []
    }

    /// Opens the device a link or a widget asked for.
    private func openRequested() {
        guard let id = requestedID else { return }
        requestedID = nil
        if let card = cards.first(where: { (card: DeviceCardModel) -> Bool in card.id == id }) { open(card) }
    }

    private func removeStaleDevices(_ devices: [TrustedDevice]) {
        let keys = devices.map(\.publicKey)
        Task {
            do {
                try await Task.detached {
                    for key in keys {
                        _ = try CoreDevice.shared.revoke(key)
                    }
                }.value
                session.refreshDeviceState()
                reloadCoreState()
            } catch {
                actionError = String(localized: "That device couldn't be removed. Try again.")
            }
        }
    }
}

private struct NoticeBanner: View {
    let icon: String
    let tint: Color
    let message: String
    let primaryTitle: LocalizedStringKey
    let primaryAction: () -> Void

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .foregroundStyle(tint)
                Text(message)
                    .font(.subheadline)
                    .foregroundStyle(.primary)
                Spacer(minLength: 8)
                Button(primaryTitle, action: primaryAction)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }

            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .top, spacing: 10) {
                    Image(systemName: icon)
                        .foregroundStyle(tint)
                        .padding(.top, 2)
                    Text(message)
                        .font(.subheadline)
                        .foregroundStyle(.primary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                HStack {
                    Spacer(minLength: 0)
                    Button(primaryTitle, action: primaryAction)
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                }
            }
        }
        .padding(12)
        .background(Color.oynaSurface, in: .rect(cornerRadius: 14))
    }
}

private struct StaleDevicesBanner: View {
    let message: String
    let onKeep: () -> Void
    let onRemove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Image(systemName: "clock.badge.questionmark")
                    .foregroundStyle(.orange)
                Text(message)
                    .font(.subheadline)
            }
            HStack(spacing: 10) {
                Button("Keep", action: onKeep)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                Button("Remove", role: .destructive, action: onRemove)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.oynaSurface, in: .rect(cornerRadius: 14))
    }
}

/// A device: picture area with a glass label plate. Tap opens it.
struct DeviceCardView: View {
    @State private var spokenBattery = ""
    /// The device symbol grows with the person's text size, within reason.
    @ScaledMetric(relativeTo: .largeTitle) private var symbolSize: CGFloat = 40
    let card: DeviceCardModel
    var compact = false
    var pictureHeight: CGFloat = 144
    let opening: Bool
    var waking: Bool = false
    /// The last still picture of this device's screen, for the person's own devices.
    var preview: UIImage? = nil
    /// Changes when this card's device was just added; 0 means no Bloom.
    let bloom: Int
    let action: () -> Void
    @State private var pressed = false
    @State private var bloomScale: CGFloat = 1
    @State private var bloomRing: Double = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: action) {
            VStack(spacing: 0) {
                if !compact {
                    ZStack {
                        RadialGradient(colors: [.oynaAccent.opacity(0.32), .oynaAccent.opacity(0.06)],
                                       center: .center, startRadius: 8, endRadius: 200)
                        if opening || waking {
                            ProgressView().controlSize(.large)
                        } else {
                            deviceIcon.font(.system(size: min(symbolSize * 1.6, 80), weight: .light))
                        }
                    }
                    .frame(height: pictureHeight)
                    .overlay {
                        if let preview, !opening, !waking {
                            Image(uiImage: preview).resizable().scaledToFit()
                                .accessibilityHidden(true)
                        }
                    }
                    .clipped()
                }
                HStack(spacing: 12) {
                    if compact {
                        ZStack {
                            if opening || waking { ProgressView() }
                            else { deviceIcon.font(.title2) }
                        }
                        .frame(width: 44, height: 44)
                        // The boxes keep their size, so the symbols stop growing here.
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .background(Color.oynaAccent.opacity(0.1), in: .rect(cornerRadius: 13))
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text(card.name).font(.headline).lineLimit(2)
                            if card.isMine, let key = card.device?.publicKey {
                                DeviceBattery(center: PhoneDrop.center, key: key, spoken: $spokenBattery).id(key)
                            }
                        }
                        HStack(spacing: 6) {
                            Circle().fill(statusDotColor).frame(width: 7, height: 7)
                            statusText.font(.subheadline).foregroundStyle(.secondary)
                        }
                    }
                    Spacer(minLength: 0)
                    if card.isKnown {
                        // The options button sits here, on top of the card.
                        Color.clear.frame(width: 44, height: 44)
                    } else {
                        Image(systemName: "plus")
                            .font(.body.weight(.semibold)).foregroundStyle(Color.oynaAccent)
                            .frame(width: 36, height: 36)
                            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                            .background(Color.oynaAccent.opacity(0.12), in: .circle)
                    }
                }
                .padding(16)
            }
            .background(Color.oynaSurface, in: .rect(cornerRadius: 20))
            .clipShape(.rect(cornerRadius: 20))
            .overlay {
                RoundedRectangle(cornerRadius: 20)
                    .strokeBorder(Color.primary.opacity(0.06), lineWidth: 1)
            }
            .overlay {
                RoundedRectangle(cornerRadius: 20)
                    .strokeBorder(Color.oynaAccent, lineWidth: 3)
                    .opacity(bloomRing)
            }
            .opacity(card.isKnown && !card.isNearby && !card.canOpenDirectly ? 0.9 : 1)
        }
        .scaleEffect(bloomScale)
        .onChange(of: bloom) { playBloom() }
        .buttonStyle(CardPressStyle(reduceMotion: reduceMotion))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(card.isKnown ? Text(card.name) : Text("\(card.name), Nearby"))
        .accessibilityValue(Text("\(statusText)\(spokenBattery)"))
        .accessibilityHint(card.isKnown ? Text("Opens this device") : Text("Adds this device after you compare a code"))
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier(card.isKnown ? "connectButton" : "nearbyDevice")
    }

    private var deviceIcon: some View {
        Image(systemName: card.symbol)
            .foregroundStyle(Color.oynaAccent)
    }

    private var statusText: Text {
        if opening { return Text("Opening…") }
        if waking { return Text("Waking…") }
        guard let lastUsed = card.lastUsedLine else { return Text(card.statusLine) }
        return Text("\(Text(card.statusLine)) · \(lastUsed)")
    }

    private var statusDotColor: Color {
        if card.isLoginWindow { return .orange }
        if !card.isKnown { return Color.oynaAccent }
        return card.isNearby ? .green : .secondary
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
    var canDiscover = true
    let add: () -> Void

    var body: some View {
        ContentUnavailableView {
            Label {
                Text("Open Oyna on your other device")
            } icon: {
                OynaMarkView(size: 64)
            }
        } description: {
            if canDiscover { Text("Both devices need to be on the same Wi-Fi. It will appear here by itself.") }
        } actions: {
            VStack(spacing: 14) {
                Button("Add a device", systemImage: "plus", action: add)
                    .buttonStyle(.glassProminent).controlSize(.large)
                if canDiscover {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Looking nearby…").font(.footnote).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }
}

// MARK: - This device

/// "This device" on iPhone and iPad: what other devices can do with it, and
/// which devices are in My Devices vs Saved (§4, §7 honest limits).
struct ThisDevicePage: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore
    @State private var myDevices: [TrustedDevice] = []
    @State private var savedDevices: [TrustedDevice] = []
    @State private var staleDevices: [TrustedDevice] = []
    @State private var loadError: String?
    @ObservedObject private var drop = PhoneDrop.center
    @ObservedObject private var share = ScreenShare.shared

    private var visibleStaleDevices: [TrustedDevice] {
        staleDevices.filter { !onboarding.isStaleDeviceSnoozed($0.publicKey) }
    }

    var body: some View {
        Form {
            Section {
                VStack(spacing: 12) {
                    Image(systemName: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                        .font(.system(size: 46, weight: .medium))
                        .foregroundStyle(Color.oynaAccent)
                        .accessibilityHidden(true)
                    Text(session.myDeviceName).font(OynaFont.title2)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 12)
            }

            Section {
                Toggle(isOn: Binding(get: { share.isOn }, set: { on in
                    if on { Task { await share.start() } } else { share.stop() }
                })) {
                    Text("Share this screen")
                    Text(share.isOn ? "Shared. Your devices can see this screen." : "Not shared. Your devices can't see this screen.")
                }
                .accessibilityIdentifier("shareScreen")
            } footer: {
                Text("Your devices can only watch. Apple doesn't allow other devices to control this one.")
            }

            if let watchers = share.watchers {
                Section("Watching now") {
                    if watchers.isEmpty { Text("No one").foregroundStyle(.secondary) }
                    ForEach(Array(watchers.enumerated()), id: \.offset) { Text($0.element) }
                    Button("Stop", role: .destructive) { share.stop() }
                }
            }

            Section {
                Picker("Receiving", selection: $drop.receives) {
                    Text("My Devices and Saved").tag(true)
                    Text("Off").tag(false)
                }
                .accessibilityIdentifier("receiving")
            } footer: {
                Text("Files arrive while Oyna is open. My Devices send without asking.")
            }

            let stale = visibleStaleDevices
            if !stale.isEmpty {
                Section {
                    let names = stale.map(\.displayName).joined(separator: ", ")
                    StaleDevicesBanner(
                        message: String(localized: "Not seen in 90 days: \(names). Still yours?"),
                        onKeep: {
                            onboarding.snoozeStaleDevices(stale.map(\.publicKey))
                        },
                        onRemove: {
                            revokeAll(stale)
                        }
                    )
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                }
            }

            if let loadError {
                Section {
                    Text(loadError)
                        .foregroundStyle(.red)
                        .font(.subheadline)
                }
            }

            Section {
                if myDevices.isEmpty {
                    Text("Devices in My Devices appear here.")
                        .foregroundStyle(.secondary)
                }
                ForEach(myDevices, id: \.publicKey, content: row)
            } header: {
                Text("My Devices")
            } footer: {
                Text("Your own devices share clipboard, files and more, and learn about each other. Removing one removes it from all your devices.")
            }

            Section {
                if savedDevices.isEmpty {
                    Text("Saved devices appear here.")
                        .foregroundStyle(.secondary)
                }
                ForEach(savedDevices, id: \.publicKey, content: row)
            } header: {
                Text("Saved")
            } footer: {
                Text("Saved devices are remembered one-to-one and never join My Devices automatically.")
            }
        }
        .navigationTitle(UIDevice.current.userInterfaceIdiom == .pad ? "This iPad" : "This iPhone")
        .task { load() }
        .onChange(of: session.deviceRefreshToken) { load() }
    }

    /// A device and what it may use; a tap opens its name, access and Remove.
    private func row(_ device: TrustedDevice) -> some View {
        NavigationLink {
            DeviceAccessView(session: session, key: device.publicKey)
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                Text(device.displayName.isEmpty ? String(localized: "Unnamed device") : device.displayName)
                    .font(.headline)
                Text(deviceSubtitle(device)).font(.caption).foregroundStyle(.secondary)
            }
            .padding(.vertical, 4)
        }
    }

    private func deviceSubtitle(_ device: TrustedDevice) -> String {
        let platformLabel: String
        switch device.platform {
        case .macOs: platformLabel = "macOS"
        case .windows: platformLabel = "Windows"
        case .linux: platformLabel = "Linux"
        case .android: platformLabel = "Android"
        case .ios: platformLabel = "iOS"
        case .unknown: platformLabel = String(localized: "Device")
        }
        var parts = [platformLabel]
        if let nick = device.nickname, !nick.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, nick != device.name {
            parts.append(device.name)
        }
        if device.permissions.clipboard { parts.append(String(localized: "Clipboard")) }
        if device.permissions.files { parts.append(String(localized: "Files")) }
        return parts.joined(separator: " · ")
    }

    private func load() {
        do {
            myDevices = try CoreDevice.shared.myDevices()
            savedDevices = try CoreDevice.shared.savedDevices()
            staleDevices = try CoreDevice.shared.staleMyDevices()
            loadError = nil
        } catch {
            loadError = String(localized: "The device list couldn't be read.")
        }
    }

    private func revokeAll(_ devices: [TrustedDevice]) {
        let keys = devices.map(\.publicKey)
        Task {
            do {
                try await Task.detached {
                    for key in keys {
                        _ = try CoreDevice.shared.revoke(key)
                    }
                }.value
                session.refreshDeviceState()
                loadError = nil
            } catch {
                loadError = String(localized: "That device couldn't be removed. Try again.")
            }
            load()
        }
    }
}

// MARK: - Settings

/// Settings (§4): rare choices only. It is the third tab; `isTab` false keeps
/// the sheet form with a Done button. Quality, codec and touch mode
/// are chosen automatically; their knobs live behind the developer toggle.
struct SettingsSheet: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore
    var isTab = false
    @Environment(\.dismiss) private var dismiss
    @State private var developer = DeveloperMode.isOn
    @State private var versionTaps = 0
    @State private var touchPadOn = TouchPadSetting.isOn
    @State private var rightSide = TouchPadLayoutStore.rightSide
    @State private var largerControls = TouchPadLayoutStore.scale > 100
    @State private var deviceNameDraft = ""
    @State private var nameError: String?
    @State private var nameSaved = false
    @State private var asksForget = false
    @State private var forgetError: String?
    @State private var selectedLanguage = UserDefaults.standard.string(forKey: "oyna.language") ?? ""

    var body: some View {
        NavigationStack {
            Form {
                Section("General") {
                    HStack {
                        Image(systemName: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                            .foregroundStyle(Color.oynaAccent)
                            .accessibilityHidden(true)
                        TextField("Device name", text: $deviceNameDraft)
                            .textInputAutocapitalization(.words)
                            .autocorrectionDisabled()
                            .submitLabel(.done)
                            .onSubmit { saveDeviceName() }
                            .accessibilityIdentifier("settingsDeviceNameField")
                            .onChange(of: deviceNameDraft) {
                                nameError = nil
                                nameSaved = false
                            }
                        Button("Save") { saveDeviceName() }
                            .disabled(deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                      || deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines) == session.myDeviceName)
                    }
                    if let nameError {
                        Text(nameError)
                            .font(.footnote)
                            .foregroundStyle(.red)
                    } else if nameSaved {
                        Text("Device name updated.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    Picker("Language", selection: $selectedLanguage) {
                        Text("System default").tag("")
                        Text("English").tag("en")
                        Text("O'zbekcha").tag("uz")
                        Text("Русский").tag("ru")
                        Text("Español").tag("es")
                    }
                    .onChange(of: selectedLanguage) {
                        if selectedLanguage.isEmpty {
                            UserDefaults.standard.removeObject(forKey: "oyna.language")
                            UserDefaults.standard.removeObject(forKey: "AppleLanguages")
                        } else {
                            UserDefaults.standard.set(selectedLanguage, forKey: "oyna.language")
                            UserDefaults.standard.set([selectedLanguage], forKey: "AppleLanguages")
                        }
                    }
                    // iOS only reads the language at launch, so say when it applies.
                    Text("Oyna switches language the next time you open it.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                Section("In a session") {
                    NavigationLink {
                        List { GestureGuideRows(trackpadMode: session.trackpadMode) }
                            .navigationTitle("Gestures")
                    } label: {
                        Label("Gestures", systemImage: "hand.tap")
                    }
                    Toggle("On-screen gamepad", isOn: $touchPadOn)
                    Picker("Right side", selection: $rightSide) {
                        Text("Right stick").tag(RightSideModeFfi.rightStick)
                        Text("Mouse look").tag(RightSideModeFfi.relativeMouse)
                    }
                    Toggle("Larger controls", isOn: $largerControls)
                    if touchPadOn {
                        Text("The gamepad appears when no controller is connected. Choose Larger controls to increase the size by 50%.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
                Section("Privacy") {
                    NavigationLink {
                        StoredDataView()
                    } label: {
                        Label("What Oyna stores", systemImage: "internaldrive")
                    }
                    Button("Forget everything…", role: .destructive) { asksForget = true }
                        .accessibilityIdentifier("forgetEverything")
                }
                Section("Help") {
                    NavigationLink {
                        GetToKnowOynaView()
                    } label: {
                        Label("Get to know Oyna", systemImage: "book")
                    }
                    Button("Show the welcome tour again", systemImage: "arrow.counterclockwise") {
                        dismiss()
                        onboarding.replayOnboarding()
                    }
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
            .onAppear { deviceNameDraft = session.myDeviceName }
            .alert("Forget everything on this device?", isPresented: $asksForget) {
                Button("Cancel", role: .cancel) {}
                Button("Forget everything", role: .destructive) { forgetEverything() }
            } message: {
                Text("This deletes this device's Oyna name and keys, every device you added and all settings. Your other devices keep this one in their list until you remove it there.")
            }
            .alert("Some of it couldn't be deleted. Try again.", isPresented: Binding(
                get: { forgetError != nil },
                set: { if !$0 { forgetError = nil } }
            )) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(forgetError ?? "")
            }
            .onChange(of: touchPadOn) { TouchPadSetting.isOn = touchPadOn }
            .onChange(of: rightSide) { TouchPadLayoutStore.rightSide = rightSide }
            .onChange(of: largerControls) {
                TouchPadLayoutStore.scale = largerControls ? 150 : 100
                session.applyTouchScale()
            }
            .scrollDismissesKeyboard(.interactively)
            .tint(Color.oynaAccent)
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(isTab ? .large : .inline)
            .toolbar {
                if !isTab {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
                }
            }
        }
    }

    private func forgetEverything() {
        Task {
            guard await StoredData.unlock() else { return }
            do { try session.forgetEverything() }
            catch { forgetError = error.localizedDescription }
        }
    }

    private func saveDeviceName() {
        let trimmed = deviceNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            nameError = String(localized: "Enter a name for this device.")
            return
        }
        do {
            try session.setDeviceName(trimmed)
            deviceNameDraft = session.myDeviceName
            nameError = nil
            nameSaved = true
        } catch {
            nameError = String(localized: "That name couldn't be saved. Try a shorter name without special characters.")
        }
    }

    private var version: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "?"
    }
}

// MARK: - Pairing

/// "123 456": the six pairing digits in two groups of three, the same on every screen.
func groupedPairingDigits(_ digits: String) -> String {
    guard digits.count == 6 else { return digits }
    return "\(digits.prefix(3)) \(digits.suffix(3))"
}

/// F2: both screens show the same six digits and four emblems.
struct PairingSheet: View {
    let prompt: PairingPrompt
    let answer: (CorePairingChoice) -> Void
    @State private var answered = false

    private var softCapReached: Bool {
        prompt.myDevicesCount >= prompt.myDevicesSoftCap
    }

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                OynaMarkView(size: 40)
                VStack(spacing: 6) {
                    Text("Add \(prompt.peerName)?").font(OynaFont.title2)
                    Text("Check that both screens show the same code.").foregroundStyle(.secondary)
                }
                .multilineTextAlignment(.center)
                VStack(spacing: 16) {
                    Text(groupedPairingDigits(prompt.digits))
                        .font(OynaFont.digits(size: 52))
                        .tracking(4)
                        // Six digits stay on one line, even at the largest text sizes.
                        .lineLimit(1)
                        .minimumScaleFactor(0.5)
                        .accessibilityLabel(Text("Code \(prompt.digits)"))
                    EmblemShapesView(shapes: prompt.shapes, colors: prompt.colors)
                }
                .padding(.vertical, 22)
                .padding(.horizontal, 28)
                .glassEffect(.regular, in: .rect(cornerRadius: OynaRadius.card))

                // One question decides the trust level: mine, saved, or this visit only.
                VStack(spacing: 10) {
                    Text("Is \(prompt.peerName) your own device?")
                        .font(.headline)
                        .multilineTextAlignment(.center)
                    Text("Your own devices share clipboard, files and more.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    if softCapReached {
                        Text(prompt.myDevicesSoftCap == 8
                             ? "You already have 8 devices in My Devices. Are all of them yours?"
                             : "You already have \(prompt.myDevicesSoftCap) devices in My Devices. Are all of them yours?")
                            .font(.caption)
                            .foregroundStyle(.orange)
                            .multilineTextAlignment(.center)
                    }
                    HStack(spacing: 10) {
                        Button {
                            finish(.acceptMine)
                        } label: {
                            Text("Yes, it's mine").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.glassProminent)
                        .accessibilityIdentifier("pairMineButton")

                        Button {
                            finish(.acceptSaved)
                        } label: {
                            Text("No, save it").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.glass)
                        .accessibilityIdentifier("pairSavedButton")
                    }
                    .controlSize(.large)

                    Button("Just this visit") { finish(.acceptOnce) }
                        .font(.callout)
                        .accessibilityHint("Lets it in this time only. Nothing is saved.")
                        .accessibilityIdentifier("pairOnceButton")
                }

                // A mismatch is the one answer that matters for safety, so it
                // gets its own clear button rather than hiding behind Cancel.
                Button("The codes don't match", role: .destructive) { finish(.reject) }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("pairRejectButton")

                HStack(spacing: 16) {
                    Button("Can't see the other screen?") { finish(.showOnly) }
                        .font(.callout)
                    Button("Cancel", role: .cancel) { finish(.reject) }
                        .font(.callout)
                }
            }
            .padding(28)
        }
        .presentationDetents([.large])
        .interactiveDismissDisabled()
        .sensoryFeedback(.success, trigger: answered)
    }

    private func finish(_ choice: CorePairingChoice) {
        switch choice {
        case .acceptSaved, .acceptMine, .acceptOnce: answered = true
        default: break
        }
        answer(choice)
    }
}
