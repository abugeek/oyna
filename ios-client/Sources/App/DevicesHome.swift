import OynaStreamCore
import SwiftUI
import UIKit
import UserNotifications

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
        }
    }

    var statusLine: LocalizedStringKey {
        if isLoginWindow { return "At the login window" }
        switch kind {
        case .nearby: return "Tap to add"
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
            let displayName = match?.resolvedName ?? host.name
            result.append(DeviceCardModel(id: host.id.uuidString, name: displayName,
                                          kind: .saved(host, isMine: resolvedIsMine),
                                          isNearby: match != nil,
                                          isLoginWindow: match?.advertisement.isLoginWindow ?? false,
                                          device: host.publicKey.flatMap { trust.byKey[$0] },
                                          lastUsed: host.lastUsed))
        }
        // Prefer a reachable device, then the most recently used one.
        result = result.enumerated().sorted { a, b in
            if a.element.isNearby != b.element.isNearby { return a.element.isNearby }
            let left = a.element.lastUsed ?? .distantPast, right = b.element.lastUsed ?? .distantPast
            return left != right ? left > right : a.offset < b.offset
        }.map(\.element)
        for host in nearby where !usedDiscovery.contains(host.id) {
            result.append(DeviceCardModel(id: host.id, name: host.displayName,
                                          kind: host.paired ? .trustedNearby(host) : .nearby(host),
                                          isNearby: true, isLoginWindow: host.advertisement.isLoginWindow,
                                          device: host.resolvedKey.flatMap { trust.byKey[$0] }))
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
    @State private var showsAddress = false
    @State private var showsScanner = false
    @State private var openingID: String?
    @State private var bloomID: String?
    @State private var trust = DeviceTrust()
    @State private var wakingID: String?
    @State private var wakeMessage: String?
    @State private var staleDevices: [TrustedDevice] = []
    @State private var notificationsDenied = false
    @State private var actionError: String?
    /// Live pictures of the person's own nearby devices (wire command 30).
    @State private var previews = CardPreviews()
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

    var body: some View {
        let all = cards
        let knownMine = all.filter { $0.isKnown && $0.isMine }
        let knownSaved = all.filter { $0.isKnown && !$0.isMine }
        let nearbyCards = all.filter { !$0.isKnown }
        let featured = all.first { $0.isKnown && $0.isNearby && !$0.isLoginWindow }
            ?? knownMine.first ?? knownSaved.first

        Group {
            if all.isEmpty && visibleStaleDevices.isEmpty && session.tierMismatchNotice == nil
                && session.discovery.localNetworkPermission != .denied && !notificationsDenied {
                EmptyDevicesView(scan: { showsScanner = true }, address: { showsAddress = true })
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 20) {
                        bannersView()
                        if all.isEmpty {
                            EmptyDevicesView(scan: { showsScanner = true }, address: { showsAddress = true },
                                             canDiscover: session.discovery.localNetworkPermission != .denied)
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
            }
        }
        .safeAreaInset(edge: .bottom) {
            if session.isConnecting {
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
            }
        }
        .navigationTitle("Devices")
        .toolbar {
            if !all.isEmpty {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Open by address", systemImage: "network") { showsAddress = true }
                }
            }
            if !all.isEmpty && ScanSheet.isAvailable {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Scan to add", systemImage: "qrcode.viewfinder") { showsScanner = true }
                        .accessibilityIdentifier("scanToAdd")
                }
            }
        }
        .sheet(isPresented: $showsAddress) { AddressSheet(session: session) }
        .fullScreenCover(isPresented: $showsScanner) {
            ScanSheet { url in session.handleOpenUrl(url, scanned: true) }
        }
        .alert(wakeMessage ?? "", isPresented: Binding(
            get: { wakeMessage != nil },
            set: { if !$0 { wakeMessage = nil } }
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
        .onChange(of: session.isConnecting) { if !session.isConnecting { openingID = nil } }
        .onChange(of: session.pairedCount) { bloomID = openingID }
        .onChange(of: session.deviceRefreshToken) { reloadCoreState() }
        .onChange(of: requestedID, initial: true) {
            guard let id = requestedID else { return }
            requestedID = nil
            if let card = cards.first(where: { $0.id == id }) { open(card) }
        }
        .onChange(of: scenePhase) {
            if scenePhase == .active {
                reloadCoreState()
                Task { await refreshPermissions() }
            }
        }
        .task {
            reloadCoreState()
            await refreshPermissions()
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

        if session.discovery.localNetworkPermission == .denied || notificationsDenied {
            NoticeBanner(
                icon: "exclamationmark.triangle.fill",
                tint: .orange,
                message: session.discovery.localNetworkPermission == .denied
                    ? String(localized: "Allow Local Network access in Settings to find nearby devices.")
                    : String(localized: "Notifications are off. You may miss pairing requests."),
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
                            Button(card.isKnown ? "Open" : "Add", systemImage: "play.rectangle") { open(card) }
                            if card.canWake {
                                Button("Wake", systemImage: "power") { wake(card) }
                            }
                            if case .saved(let host, _) = card.kind {
                                Button("Remove", systemImage: "trash", role: .destructive) {
                                    previews.forget(card.id)
                                    session.forgetHost(host)
                                }
                            }
                        } preview: {
                            DeviceCardView(card: card, opening: false, waking: false,
                                           preview: previews.images[card.id], bloom: 0) {}
                                .frame(width: 300)
                        }
                    }
                }
            }
        }
    }

    /// One primary action per card: open a known device, add a nearby one.
    private func open(_ card: DeviceCardModel) {
        guard !session.isConnecting, wakingID == nil else { return }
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
        openingID = card.id
        switch card.kind {
        case .saved(let host, _):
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

    /// Sends a sleeping machine its magic packet, then opens it as soon as it
    /// shows up nearby, giving it 30 seconds.
    private func wake(_ card: DeviceCardModel) {
        guard let key = card.device?.publicKey, wakingID == nil else { return }
        wakingID = card.id
        Task {
            let sent = await Task.detached { (try? CoreDevice.shared.wake(publicKey: key)) != nil }.value
            guard sent else {
                wakingID = nil
                wakeMessage = String(localized: "Couldn't wake \(card.name).")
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
            wakeMessage = String(localized: "\(card.name) didn't wake. Check it's plugged in and on the same network.")
        }
    }

    private func reloadCoreState() {
        trust = .load()
        staleDevices = (try? CoreDevice.shared.staleMyDevices()) ?? []
    }

    private func refreshPermissions() async {
        let settings = await UNUserNotificationCenter.current().notificationSettings()
        notificationsDenied = settings.authorizationStatus == .denied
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
                        Text(card.name).font(.headline).lineLimit(2)
                        HStack(spacing: 6) {
                            Circle().fill(statusDotColor).frame(width: 7, height: 7)
                            statusText.font(.subheadline).foregroundStyle(.secondary)
                        }
                    }
                    Spacer(minLength: 0)
                    Image(systemName: card.canWake && !card.canOpenDirectly ? "power" : (card.isKnown ? "play.fill" : "plus"))
                        .font(.body.weight(.semibold)).foregroundStyle(Color.oynaAccent)
                        .frame(width: 36, height: 36)
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .background(Color.oynaAccent.opacity(0.12), in: .circle)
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
        .accessibilityValue(statusText)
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
    let scan: () -> Void
    let address: () -> Void
    var canDiscover = true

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
                if ScanSheet.isAvailable {
                    Button("Scan to add", systemImage: "qrcode.viewfinder", action: scan)
                        .buttonStyle(.glassProminent).controlSize(.large)
                    Button("Open by address", action: address)
                } else {
                    Button("Open by address", systemImage: "network", action: address)
                        .buttonStyle(.glassProminent).controlSize(.large)
                }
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
    @State private var editingDevice: TrustedDevice?
    @State private var nicknameDraft = ""
    @State private var confirmingRemoveMine: TrustedDevice?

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
                    Text("Your other devices can't open this \(UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"). Apple doesn't allow other devices to control it.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 12)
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
                ForEach(myDevices, id: \.publicKey) { device in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(device.displayName.isEmpty ? String(localized: "Unnamed device") : device.displayName)
                            .font(.headline)
                        Text(deviceSubtitle(device))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        HStack(spacing: 12) {
                            Button("Rename on this device") {
                                editingDevice = device
                                nicknameDraft = device.nickname ?? ""
                            }
                            .buttonStyle(.borderless)
                            .font(.caption)
                            Spacer()
                            Button("Remove", role: .destructive) {
                                confirmingRemoveMine = device
                            }
                            .buttonStyle(.borderless)
                            .font(.caption)
                        }
                        .padding(.top, 4)
                    }
                    .padding(.vertical, 4)
                    .swipeActions {
                        Button("Remove", role: .destructive) { confirmingRemoveMine = device }
                    }
                }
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
                ForEach(savedDevices, id: \.publicKey) { device in
                    SavedDeviceRow(
                        device: device,
                        subtitle: deviceSubtitle(device),
                        onSetAskEachTime: { ask in setAskEachTime(device, ask: ask) },
                        onToggleClipboard: { enabled in setPermissions(device, clipboard: enabled, files: device.permissions.files) },
                        onToggleFiles: { enabled in setPermissions(device, clipboard: device.permissions.clipboard, files: enabled) },
                        onPromoteToMine: { promoteToMine(device) },
                        onRename: {
                            editingDevice = device
                            nicknameDraft = device.nickname ?? ""
                        },
                        onRemove: { removeSaved(device) }
                    )
                }
            } header: {
                Text("Saved")
            } footer: {
                Text("Saved devices are remembered one-to-one and never join My Devices automatically.")
            }
        }
        .navigationTitle(UIDevice.current.userInterfaceIdiom == .pad ? "This iPad" : "This iPhone")
        .task { load() }
        .onChange(of: session.deviceRefreshToken) { load() }
        .alert("Rename on this device", isPresented: Binding(
            get: { editingDevice != nil },
            set: { if !$0 { editingDevice = nil } }
        )) {
            TextField("Nickname", text: $nicknameDraft)
            Button("Cancel", role: .cancel) { editingDevice = nil }
            Button("Save") {
                if let device = editingDevice {
                    saveNickname(device, nickname: nicknameDraft)
                }
                editingDevice = nil
            }
        } message: {
            Text("Only this device shows this nickname.")
        }
        .confirmationDialog(
            "Remove \(confirmingRemoveMine?.displayName ?? "")?",
            isPresented: Binding(
                get: { confirmingRemoveMine != nil },
                set: { if !$0 { confirmingRemoveMine = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Remove", role: .destructive) {
                if let device = confirmingRemoveMine {
                    revoke(device)
                }
                confirmingRemoveMine = nil
            }
            Button("Cancel", role: .cancel) { confirmingRemoveMine = nil }
        } message: {
            Text("Removes it from all your devices")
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
        if let nick = device.nickname, !nick.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, nick != device.name {
            return "\(platformLabel) · \(device.name)"
        }
        return platformLabel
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

    private func setAskEachTime(_ device: TrustedDevice, ask: Bool) {
        do {
            try CoreDevice.shared.setAskEachTime(device.publicKey, ask: ask)
            loadError = nil
        } catch {
            loadError = String(localized: "That setting couldn't be saved. Try again.")
        }
        load()
    }

    private func setPermissions(_ device: TrustedDevice, clipboard: Bool, files: Bool) {
        let updated = Permissions(
            view: device.permissions.view,
            control: device.permissions.control,
            clipboard: clipboard,
            files: files
        )
        do {
            try CoreDevice.shared.setPermissions(device.publicKey, permissions: updated)
            loadError = nil
        } catch {
            loadError = String(localized: "Permissions couldn't be updated. Try again.")
        }
        load()
    }

    private func promoteToMine(_ device: TrustedDevice) {
        let key = device.publicKey
        Task {
            do {
                _ = try await Task.detached {
                    try CoreDevice.shared.promoteToMine(key)
                }.value
                session.refreshDeviceState()
                loadError = nil
            } catch {
                loadError = String(localized: "That device couldn't be added to My Devices. Try again.")
            }
            load()
        }
    }

    private func saveNickname(_ device: TrustedDevice, nickname: String) {
        let trimmed = nickname.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            try CoreDevice.shared.setDeviceNickname(device.publicKey, nickname: trimmed.isEmpty ? nil : trimmed)
            session.refreshDeviceState()
            loadError = nil
        } catch {
            loadError = String(localized: "That nickname couldn't be saved. Try again.")
        }
        load()
    }

    private func removeSaved(_ device: TrustedDevice) {
        do {
            try CoreDevice.shared.removeSavedDevice(device.publicKey)
            session.refreshDeviceState()
            loadError = nil
        } catch {
            loadError = String(localized: "That device couldn't be removed. Try again.")
        }
        load()
    }

    private func revoke(_ device: TrustedDevice) {
        let key = device.publicKey
        Task {
            do {
                _ = try await Task.detached {
                    try CoreDevice.shared.revoke(key)
                }.value
                session.refreshDeviceState()
                loadError = nil
            } catch {
                loadError = String(localized: "That device couldn't be removed. Try again.")
            }
            load()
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

private struct SavedDeviceRow: View {
    let device: TrustedDevice
    let subtitle: String
    let onSetAskEachTime: (Bool) -> Void
    let onToggleClipboard: (Bool) -> Void
    let onToggleFiles: (Bool) -> Void
    let onPromoteToMine: () -> Void
    let onRename: () -> Void
    let onRemove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(device.displayName.isEmpty ? String(localized: "Unnamed device") : device.displayName)
                    .font(.headline)
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Toggle("Ask me each time", isOn: Binding(
                get: { device.askEachTime },
                set: { onSetAskEachTime($0) }
            ))
            Toggle("Clipboard", isOn: Binding(
                get: { device.permissions.clipboard },
                set: { onToggleClipboard($0) }
            ))
            Toggle("Files", isOn: Binding(
                get: { device.permissions.files },
                set: { onToggleFiles($0) }
            ))

            VStack(alignment: .leading, spacing: 8) {
                Button("Make it my device", action: onPromoteToMine)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                HStack(spacing: 12) {
                    Button("Rename on this device", action: onRename)
                        .buttonStyle(.borderless)
                        .font(.caption)
                    Spacer()
                    Button("Remove", role: .destructive, action: onRemove)
                        .buttonStyle(.borderless)
                        .font(.caption)
                }
            }
            .padding(.top, 2)
        }
        .padding(.vertical, 6)
        .swipeActions {
            Button("Remove", role: .destructive, action: onRemove)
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
    @State private var selectedLanguage = UserDefaults.standard.string(forKey: "oyna.language") ?? ""

    var body: some View {
        NavigationStack {
            Form {
                Section("This device") {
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
                }
                Section("How touch works") {
                    NavigationLink {
                        List { GestureGuideRows(trackpadMode: session.trackpadMode) }
                            .navigationTitle("Gestures")
                    } label: {
                        Label("Gestures", systemImage: "hand.tap")
                    }
                }
                Section("Controllers") {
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

/// Keep edits local until a connection is requested. Cancelling must not
/// disconnect a session or replace the current device with a sample address.
struct AddressSheet: View {
    @Bindable var session: ClientSession
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var port = String(ConnectionSettings.defaultPort)
    @State private var code = ""

    private var target: ConnectionSettings? {
        let host = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !host.contains(where: { $0.isWhitespace }), let number = Int(port) else { return nil }
        var settings = ConnectionSettings(arguments: [])
        settings.host = host
        settings.port = number
        return settings.isValid ? settings : nil
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Remote address", text: $address)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .accessibilityIdentifier("hostAddress")
                    LabeledContent("Port") {
                        TextField("Port", text: $port)
                            .multilineTextAlignment(.trailing)
                            .keyboardType(.numberPad)
                            .accessibilityIdentifier("hostPort")
                    }
                } footer: {
                    if !(1...65535).contains(Int(port) ?? 0) {
                        Text("Enter a port between 1 and 65535.").foregroundStyle(.red)
                    }
                }
                Section {
                    SecureField("Long code from an older host", text: $code)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("pairingCode")
                }
                Section {
                    Button("Pair with this host", systemImage: "person.badge.key") { open(pair: true) }
                        .accessibilityIdentifier("pairDeviceButton")
                    Button("Connect", systemImage: "play.fill") { open(pair: false) }
                        .accessibilityIdentifier("addressConnectButton")
                } footer: {
                    Text("Pair the first time you open a device. If you’ve paired before, choose Connect.")
                }
                .disabled(target == nil)
            }
            .scrollDismissesKeyboard(.interactively)
            .tint(Color.oynaAccent)
            .navigationTitle("Open by address")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }

    private func open(pair: Bool) {
        guard let target else { return }
        session.newHost()
        session.settings = target
        session.pairingCode = code.trimmingCharacters(in: .whitespacesAndNewlines)
        dismiss()
        if pair { session.pair() } else { session.connect() }
    }
}

// MARK: - Pairing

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
                    Text("Compare the code and shapes on both devices. Cancel if anything differs.").foregroundStyle(.secondary)
                }
                .multilineTextAlignment(.center)
                VStack(spacing: 16) {
                    Text(prompt.digits.count == 6 ? "\(prompt.digits.prefix(3)) \(prompt.digits.suffix(3))" : prompt.digits)
                        .font(OynaFont.digits(size: 52))
                        .tracking(4).lineLimit(1).minimumScaleFactor(0.55)
                        .accessibilityLabel(Text("Code \(prompt.digits)"))
                    EmblemShapesView(shapes: prompt.shapes, colors: prompt.colors)
                }
                .padding(.vertical, 22)
                .padding(.horizontal, 28)
                .glassEffect(.regular, in: .rect(cornerRadius: 28))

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
