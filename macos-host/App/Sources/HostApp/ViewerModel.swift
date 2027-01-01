import AppKit
import Combine
import OynaHostFfi
import OynaHostKit
import OynaStreamCore
import OynaRender
import SwiftUI

/// One device on the Devices page: found nearby, remembered, or both.
struct DeviceCard: Identifiable, Hashable {
    enum Phase: Hashable {
        case idle
        case pairing
        case connecting
        /// A magic packet went out; waiting for the device to show up.
        case waking
        case open
        case unreachable
        case failed(String)
    }

    /// Stable across address changes: the name the device advertises. A paired
    /// device with no address goes by its key, because two phones are often
    /// both called "iPhone".
    var id: String { host.isEmpty ? deviceID ?? name : name }
    let name: String
    var host: String
    var port: UInt16
    var role: String
    /// Which stored tier this device belongs to, or `nil` when it is only nearby.
    var tier: DeviceTier?
    /// Matching stored record from the core trust store, if available.
    var stored: TrustedDevice?
    var direct = false
    /// Seen in the last scan.
    var isNearby: Bool
    var phase: Phase = .idle
    /// When a session to it last opened on this Mac; nil when never.
    var lastUsed: Date?

    var isKnown: Bool { tier != nil }
    var isMine: Bool { tier == .mine }
    var isSaved: Bool { tier == .saved }
    var isLoginWindow: Bool { role == "loginwindow" }
    /// It takes files but can't be opened, such as an iPhone.
    var isFilesOnly: Bool { role == "files" }
    /// A paired phone or tablet that isn't sharing its screen now, so this Mac
    /// has nothing to open; it can open this Mac or start sharing from there.
    var opensThisMacOnly: Bool { role == DeviceCard.viewerRole }

    /// The role of a card made for a paired phone or tablet that isn't found nearby.
    static let viewerRole = "viewer"

    var displayName: String {
        stored?.displayName ?? name
    }

    /// The id the iPhone and other Oyna apps know this device by; nil until
    /// it is paired, because only pairing tells this Mac its key.
    var deviceID: String? { stored?.deviceID }

    /// The one status line under the name (§3: no addresses, no protocol words).
    var statusLine: String {
        switch phase {
        case .pairing: return L("card.pairing", "Checking the code…")
        case .connecting: return L("card.opening", "Opening…")
        case .waking: return L("card.waking", "Waking…")
        case .open: return L("card.open", "Open in a window")
        case .failed(let message): return message
        case .unreachable, .idle: break
        }
        if isFilesOnly { return L("drop.ready", "Ready for files") }
        if opensThisMacOnly {
            return L("card.opens_this_mac", "Paired · Opens this Mac from there")
        }
        let state: String
        if direct && !isNearby {
            state = L("card.direct", "Saved address")
        } else if !isNearby {
            state = stored?.canWake == true
                ? L("card.asleep", "Asleep · Click to wake")
                : L("card.unreachable", "Turned off or on another network")
        } else if isLoginWindow {
            state = L("card.login_window", "At the login window")
        } else if isKnown {
            state = L("card.ready", "Ready")
        } else {
            return L("card.nearby", "New device nearby · Click to add")
        }
        guard let lastUsedLine else { return state }
        return "\(state) · \(lastUsedLine)"
    }

    /// "Last used today", "yesterday", "3 days ago" or a date; nil when never.
    var lastUsedLine: String? {
        guard let lastUsed else { return nil }
        let calendar = Calendar.current
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: lastUsed),
                                           to: calendar.startOfDay(for: .now)).day ?? 0
        switch days {
        case ...0: return L("card.last_used_today", "Last used today")
        case 1: return L("card.last_used_yesterday", "Last used yesterday")
        case 2..<7: return LF("card.last_used_days", "Last used %d days ago", days)
        default:
            return LF("card.last_used_date", "Last used %@",
                      lastUsed.formatted(.dateTime.month(.abbreviated).day()))
        }
    }
}

/// A device this Mac paired with, kept so its card stays when it is away.
private struct RememberedDevice: Codable, Hashable {
    let name: String
    var host: String
    var port: UInt16
    var direct: Bool? = nil
    /// When a session to it last opened.
    var lastUsed: Date? = nil
    /// The shared device id (`DeviceID`), filled in once the device is paired.
    /// Names change and repeat; this does not.
    var deviceID: String? = nil
}

/// State for the pairing sheet: the code and emblem both screens compare.
struct ViewerPairingPrompt: Identifiable {
    let id = UUID()
    let peerName: String
    let digits: String
    let shapes: [UInt8]
    let colors: [UInt8]
    var typedCode = ""
}

/// The Devices window: discover, add and open. One session at a time,
/// because the app is one person watching one screen.
@MainActor
final class ViewerModel: ObservableObject {
    @Published var place: DevicesPlace? = .devices
    /// The Add a device sheet is open.
    @Published var adding = false
    @Published private(set) var cards: [DeviceCard] = []
    @Published private(set) var myDevices: [TrustedDevice] = []
    @Published private(set) var savedDevices: [TrustedDevice] = []
    @Published private(set) var staleMyDevices: [TrustedDevice] = []
    @Published private(set) var myDevicesSoftCap: Int = 8
    @Published var pairing: ViewerPairingPrompt?
    /// Shown when local chose Mine and peer resolved to a lower tier.
    @Published var pairingNotice: String?
    /// Shown when a device management operation fails.
    @Published var deviceActionError: String?
    @Published private(set) var listeningName: String?
    private var listener: RemoteListener?
    private var listeningEvents: ListeningBridge?

    func listen(_ card: DeviceCard) {
        guard card.isMine, let key = card.stored?.publicKey, window == nil else { return }
        stopListening()
        let directory = deviceDirectory
        let name = TrustedDeviceStore.deviceName(at: deviceDirectoryURL)
        let bridge = ListeningBridge()
        bridge.ended = { [weak self, weak bridge] in
            guard let self, let bridge, self.listeningEvents === bridge else { return }
            self.stopListening()
            self.deviceActionError = String(localized: "Audio unavailable.")
        }
        listeningEvents = bridge
        listeningName = card.displayName
        let host = card.host, port = card.port
        Task { [weak self] in
            do {
                let link = try await Task.detached {
                    try RemoteListener.start(host: host, port: port, deviceDir: directory, name: name,
                                             key: key, events: bridge)
                }.value
                guard let self, self.listeningEvents === bridge else { link.stop(); return }
                self.listener = link
            } catch { bridge.ended() }
        }
    }

    func stopListening() {
        listener?.stop()
        listener = nil
        listeningEvents?.stop()
        listeningEvents = nil
        listeningName = nil
    }
    /// A short line under the grid for things that are not about one card.
    @Published var status = ""
    @Published private(set) var hasScannedOnce = false
    @Published private(set) var openCardID: String?
    /// Plays the Bloom once when a device is added.
    @Published var justAdded: String?

    private(set) var session: RemoteSession? {
        didSet { UniversalClipboard.shared.viewing = session != nil }
    }
    /// The card whose session starts with the file picker.
    private var filesFor: String?
    private var pairingAttempt: ViewerPairing?
    private var pairingCardID: String?
    private var pairingPeerName: String?
    private var pairingLocalChoice: OynaHostFfi.PairingChoice?
    private var window: ViewerWindowController?
    private var remembered: [RememberedDevice] = []
    /// The text both sides last agreed on, so a clipboard sync never echoes.
    private var localPictureCopy: Int?
    private var lastClipboardText: String?
    private var lastFound: [DiscoveredHost] = []
    private var dropDevices: AnyCancellable?
    /// Offered to the person's other Apple devices while a session is open.
    private var handoff: NSUserActivity?
    /// Live pictures for the person's own devices (wire command 30).
    private let previews = CardPreviews()
    @Published private(set) var previewImages: [String: NSImage] = [:]

    private static let rememberedKey = "rememberedDevices"

    var deviceDirectoryURL: URL {
        HostIdentity.defaultDeviceDirectory()
    }

    var deviceDirectory: String {
        deviceDirectoryURL.path
    }

    var connectedName: String? {
        guard let openCardID else { return nil }
        return cards.first { $0.id == openCardID }?.displayName
    }

    init() {
        if let data = UserDefaults.standard.data(forKey: Self.rememberedKey),
           let decoded = try? JSONDecoder().decode([RememberedDevice].self, from: data) {
            remembered = decoded
        }
    }

    // MARK: - Stored device management (Task 27)

    func refreshStoredDevices() {
        let dir = deviceDirectoryURL
        do {
            let snapshot = try TrustedDeviceStore.snapshot(at: dir)
            if myDevices != snapshot.mine { myDevices = snapshot.mine }
            if savedDevices != snapshot.saved { savedDevices = snapshot.saved }
            if staleMyDevices != snapshot.stale { staleMyDevices = snapshot.stale }
            if myDevicesSoftCap != snapshot.softCap { myDevicesSoftCap = snapshot.softCap }
            deviceActionError = nil
        } catch {
            log("viewer: could not load stored devices: \(error)")
        }
        fillRememberedIDs()
        MacDrop.center?.refresh()
        merge(lastFound)
    }

    /// Shows devices as they get ready for files, or stop.
    func followDrop() {
        MacDrop.center?.openScreen = { [weak self] host, port, peer in self?.openShown(host: host, port: port, peer: peer) }
        dropDevices = MacDrop.center?.$ready.removeDuplicates().receive(on: RunLoop.main).sink { [weak self] _ in
            guard let self else { return }
            merge(lastFound)
        }
    }

    func promoteToMine(_ device: TrustedDevice) {
        do {
            try TrustedDeviceStore.promoteToMine(device.publicKey, at: deviceDirectoryURL)
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    /// Sends a sleeping device its magic packet, then opens it as soon as a
    /// scan finds it, giving it 30 seconds.
    func wake(_ card: DeviceCard) {
        guard let stored = card.stored, stored.canWake else { return }
        let id = card.id
        let name = card.name
        let key = stored.publicKey
        let directory = deviceDirectoryURL
        setPhase(.waking, for: id)
        Task.detached { [weak self] in
            let sent: Bool
            do {
                _ = try TrustedDeviceStore.wake(key, at: directory)
                sent = true
            } catch {
                sent = false
            }
            await self?.waitForWake(id: id, name: name, sent: sent)
        }
    }

    private func waitForWake(id: String, name: String, sent: Bool) async {
        guard sent else {
            setPhase(.failed(LF("card.wake_failed", "Couldn't send the wake signal to %@.", name)), for: id)
            return
        }
        // Keep listening for the requested host even if the menu just closed.
        startWatching()
        defer { stopWatching() }
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            try? await Task.sleep(for: .seconds(1))
            guard let card = cards.first(where: { $0.id == id }), card.phase == .waking else { return }
            if card.isNearby {
                setPhase(.idle, for: id)
                connect(card)
                return
            }
            probeFallback(minimumInterval: 3)
        }
        if cards.first(where: { $0.id == id })?.phase == .waking {
            setPhase(.failed(LF("card.wake_timeout",
                                "%@ didn't wake up. Waking works best on Ethernet, or with an Apple TV or HomePod nearby.",
                                name)), for: id)
        }
    }

    func removeStoredDevice(_ device: TrustedDevice) {
        do {
            try TrustedDeviceStore.revoke(device, at: deviceDirectoryURL)
            remembered.removeAll { $0.name == device.name || $0.name == device.displayName }
            saveRemembered()
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    func setAskEachTime(_ device: TrustedDevice, ask: Bool) {
        do {
            try TrustedDeviceStore.setAskEachTime(device.publicKey, ask: ask, at: deviceDirectoryURL)
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    func setClipboardAllowed(_ device: TrustedDevice, allowed: Bool) {
        do {
            try TrustedDeviceStore.setPermissions(
                device.publicKey,
                view: device.canView,
                control: device.canControl,
                clipboard: allowed,
                files: device.canFiles,
                at: deviceDirectoryURL
            )
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    func setFilesAllowed(_ device: TrustedDevice, allowed: Bool) {
        do {
            try TrustedDeviceStore.setPermissions(
                device.publicKey,
                view: device.canView,
                control: device.canControl,
                clipboard: device.canClipboard,
                files: allowed,
                at: deviceDirectoryURL
            )
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    func setNickname(_ device: TrustedDevice, nickname: String?) {
        do {
            try TrustedDeviceStore.setNickname(device.publicKey, nickname: nickname, at: deviceDirectoryURL)
            refreshStoredDevices()
        } catch {
            deviceActionError = "\(error)"
        }
    }

    func keepStaleDevices() {
        TrustedDeviceStore.keepStaleDevices(staleMyDevices)
        refreshStoredDevices()
    }

    func removeStaleDevices() {
        let stale = staleMyDevices
        for device in stale {
            do {
                try TrustedDeviceStore.revoke(device, at: deviceDirectoryURL)
                remembered.removeAll { $0.name == device.name || $0.name == device.displayName }
            } catch {
                deviceActionError = "\(error)"
            }
        }
        saveRemembered()
        refreshStoredDevices()
    }

    // MARK: - Lists update by themselves (§3: no Refresh)

    // The window, popover and a pending Wake action share one system browser.
    private let bonjour = BonjourBrowser()
    private var watchers = 0
    private var previewWatchers = 0
    private var services: [NearbyService] = []
    private var fallback: [NearbyService] = []
    private var maintenance: Timer?
    private var probeTask: Task<Void, Never>?
    private var resolveTask: Task<Void, Never>?
    private var lastProbe: ContinuousClock.Instant?

    func startWatching(showPreviews: Bool = false) {
        if showPreviews && previewWatchers == 0 {
            DispatchQueue.global(qos: .utility).async { MetalPresenter.prepareDefaultPipeline() }
        }
        watchers += 1
        if showPreviews { previewWatchers += 1 }
        guard watchers == 1 else {
            if showPreviews { refreshPreviews() }
            return
        }
        refreshStoredDevices()
        bonjour.start { [weak self] endpoints in
            guard let self else { return }
            self.services = endpoints.map {
                NearbyService(name: $0.name, addresses: $0.addresses, port: $0.port,
                              role: $0.role, security: $0.security, rid: $0.rid)
            }
            self.resolveServices()
        }
        // Reopening the menu in quick succession can reuse the last UDP reply.
        if let lastProbe, lastProbe.duration(to: .now) < .seconds(3) {
            resolveServices()
        } else {
            fallback = []
            probeFallback(minimumInterval: 0)
        }
        let timer = Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.bonjour.retryUnresolved()
                self?.probeFallback(minimumInterval: 10)
            }
        }
        timer.tolerance = 2
        maintenance = timer
    }

    func stopWatching(showPreviews: Bool = false) {
        if showPreviews {
            previewWatchers -= 1
            if previewWatchers == 0 { previews.clear() }
        }
        watchers -= 1
        guard watchers == 0 else { return }
        endHover()
        maintenance?.invalidate()
        maintenance = nil
        bonjour.stop()
        probeTask?.cancel()
        probeTask = nil
        resolveTask?.cancel()
        resolveTask = nil
        services = []
    }

    private func probeFallback(minimumInterval: Int) {
        guard watchers > 0, probeTask == nil else { return }
        let now = ContinuousClock.now
        if let lastProbe, lastProbe.duration(to: now) < .seconds(minimumInterval) { return }
        probeTask = Task { [weak self] in
            let result = await Task.detached(priority: .utility) { probeBroadcastServices() }.value
            guard !Task.isCancelled, let self else { return }
            self.probeTask = nil
            self.lastProbe = now
            self.fallback = result
            self.resolveServices()
        }
    }

    private func resolveServices() {
        // Coalesce a burst of address/TXT callbacks into one trust-store lookup.
        resolveTask?.cancel()
        resolveTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(100))
            guard !Task.isCancelled, let self else { return }
            let combined = self.services + self.fallback
            let found = await Task.detached(priority: .utility) {
                resolveNearbyHosts(services: combined)
            }.value
            guard !Task.isCancelled else { return }
            if !self.hasScannedOnce { self.hasScannedOnce = true }
            if self.lastFound != found {
                self.lastFound = found
                self.merge(found)
            }
            self.refreshPreviews()
        }
    }

    private func refreshPreviews() {
        guard previewWatchers > 0 else { return }
        if previews.onChange == nil {
            previews.onChange = { [weak self] in
                guard let self else { return }
                self.previewImages = self.previews.images
            }
        }
        previews.refresh(cards: cards, openCardID: openCardID, deviceDir: deviceDirectory,
                         instanceName: TrustedDeviceStore.deviceName(at: deviceDirectoryURL))
    }

    private func storedMatch(forName name: String) -> TrustedDevice? {
        let all = myDevices + savedDevices
        if let id = remembered.first(where: { $0.name == name })?.deviceID,
           let byID = all.first(where: { $0.deviceID == id }) {
            return byID
        }
        return all.first { $0.name == name || $0.displayName == name }
    }

    /// Writes the shared id onto remembered devices that are paired, so a
    /// rename on the other side no longer loses the match.
    private func fillRememberedIDs() {
        let all = myDevices + savedDevices
        var changed = false
        for index in remembered.indices where remembered[index].deviceID == nil {
            let name = remembered[index].name
            if let match = all.first(where: { $0.name == name || $0.displayName == name }) {
                remembered[index].deviceID = match.deviceID
                changed = true
            }
        }
        if changed { saveRemembered() }
    }

    private func merge(_ found: [DiscoveredHost]) {
        var next: [DeviceCard] = []
        let previous = Dictionary(cards.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        for host in found {
            let stored = storedMatch(forName: host.name)
            let tier: DeviceTier? = if let stored {
                stored.tier
            } else if host.paired || remembered.contains(where: { $0.name == host.name }) {
                .saved
            } else {
                nil
            }
            var card = DeviceCard(
                name: host.name,
                host: host.host,
                port: host.port,
                role: host.role,
                tier: tier,
                stored: stored,
                isNearby: true,
                lastUsed: remembered.first(where: { $0.name == host.name })?.lastUsed
            )
            if let old = previous[card.id] { card.phase = old.phase == .unreachable ? .idle : old.phase }
            if tier != nil { updateRemembered(name: host.name, host: host.host, port: host.port) }
            next.append(card)
        }
        for device in remembered where !next.contains(where: {
            $0.name.caseInsensitiveCompare(device.name) == .orderedSame ||
                ($0.host == device.host && $0.tier != nil)
        }) {
            let stored = storedMatch(forName: device.name)
            var card = DeviceCard(
                name: device.name,
                host: device.host,
                port: device.port,
                role: "host",
                tier: stored?.tier ?? .saved,
                stored: stored,
                direct: device.direct == true,
                isNearby: false,
                lastUsed: device.lastUsed
            )
            if let old = previous[card.id], old.phase == .open || old.phase == .connecting || old.phase == .waking {
                card.phase = old.phase
            }
            next.append(card)
        }
        // My Devices that only take files, such as an iPhone.
        for ready in MacDrop.center?.nearby ?? [] {
            guard let stored = myDevices.first(where: { $0.publicKey == ready.key }),
                  !next.contains(where: { Self.card($0, matches: stored) }) else { continue }
            next.append(DeviceCard(name: ready.name, host: "", port: 0, role: "files", tier: .mine, stored: stored, isNearby: true))
        }
        // A typed endpoint has no discovery record while it is compared or open.
        for card in cards where card.direct && (card.id == pairingCardID || card.id == openCardID) && !next.contains(where: { $0.id == card.id }) {
            next.append(card)
        }
        // Paired devices that nothing above found. A phone or tablet
        // advertises itself only while it shares its screen, and a computer that
        // paired by connecting here is not in `remembered`; without this they
        // were paired but never listed.
        for device in myDevices + savedDevices where !next.contains(where: { Self.card($0, matches: device) }) {
            var card = DeviceCard(
                name: device.name,
                host: "",
                port: 0,
                role: Self.isComputer(device) ? "host" : DeviceCard.viewerRole,
                tier: device.tier,
                stored: device,
                isNearby: false
            )
            // Keeps "Open Oyna on …" on the card after it was clicked.
            if let old = previous[card.id] { card.phase = old.phase }
            next.append(card)
        }
        // My Devices first, then Saved, then nearby ones; the last used first
        // among reachable devices inside each group, then by name.
        next.sort { lhs, rhs in
            let lhsRank = lhs.isMine ? 0 : (lhs.isSaved ? 1 : 2)
            let rhsRank = rhs.isMine ? 0 : (rhs.isSaved ? 1 : 2)
            if lhsRank != rhsRank { return lhsRank < rhsRank }
            if lhs.isNearby != rhs.isNearby { return lhs.isNearby }
            let lhsUsed = lhs.lastUsed ?? .distantPast, rhsUsed = rhs.lastUsed ?? .distantPast
            if lhsUsed != rhsUsed { return lhsUsed > rhsUsed }
            return lhs.displayName.localizedStandardCompare(rhs.displayName) == .orderedAscending
        }
        if next != cards { cards = next }
    }

    /// Whether `card` already stands for the stored `device`.
    static func card(_ card: DeviceCard, matches device: TrustedDevice) -> Bool {
        if let stored = card.stored {
            return stored.publicKey == device.publicKey
        }
        return card.name.caseInsensitiveCompare(device.name) == .orderedSame
            || card.name.caseInsensitiveCompare(device.displayName) == .orderedSame
    }

    /// Phones and tablets share their screen only when asked to on them;
    /// everything else keeps sharing, so this Mac may find it nearby later.
    static func isComputer(_ device: TrustedDevice) -> Bool {
        switch device.platformRaw {
        case .ios, .android: return false
        case .windows, .macOs, .linux, .unknown: return true
        }
    }

    private func setPhase(_ phase: DeviceCard.Phase, for id: String) {
        guard let index = cards.firstIndex(where: { $0.id == id }) else { return }
        cards[index].phase = phase
    }

    /// Stamps a remembered device as just opened, so it sorts first and says "today".
    private func markUsed(_ name: String) {
        guard let index = remembered.firstIndex(where: { $0.name == name }) else { return }
        remembered[index].lastUsed = .now
        saveRemembered()
        if let card = cards.firstIndex(where: { $0.id == name }) { cards[card].lastUsed = .now }
    }

    private func remember(_ card: DeviceCard, as authenticatedName: String? = nil, tier: DeviceTier) {
        let name = authenticatedName?.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedName = (name?.isEmpty == false ? name! : card.name)
        if let index = remembered.firstIndex(where: { $0.name == resolvedName }) {
            if card.direct { remembered[index].direct = true; saveRemembered() }
            updateRemembered(name: resolvedName, host: card.host, port: card.port)
        } else {
            remembered.append(RememberedDevice(name: resolvedName, host: card.host, port: card.port, direct: card.direct))
            saveRemembered()
        }
        if resolvedName != card.id {
            cards.removeAll { $0.id == resolvedName }
        }
        refreshStoredDevices()
        if let index = cards.firstIndex(where: { $0.id == card.id }) {
            let stored = storedMatch(forName: resolvedName)
            if resolvedName == card.name {
                cards[index].tier = stored?.tier ?? tier
                cards[index].stored = stored
            } else {
                cards[index] = DeviceCard(
                    name: resolvedName,
                    host: card.host,
                    port: card.port,
                    role: card.role,
                    tier: stored?.tier ?? tier,
                    stored: stored,
                    direct: card.direct,
                    isNearby: card.isNearby,
                    phase: cards[index].phase
                )
            }
        }
    }

    private func updateRemembered(name: String, host: String, port: UInt16) {
        guard let index = remembered.firstIndex(where: { $0.name == name }),
              remembered[index].host != host || remembered[index].port != port else { return }
        remembered[index].host = host
        remembered[index].port = port
        saveRemembered()
    }

    /// Removes the card and its stored pairing.
    func forget(_ card: DeviceCard) {
        previews.forget(card.id)
        if let stored = card.stored {
            removeStoredDevice(stored)
        }
        if !card.host.isEmpty { remembered.removeAll { $0.name == card.name } }
        saveRemembered()
        if card.isNearby, let index = cards.firstIndex(where: { $0.id == card.id }) {
            cards[index].tier = nil
            cards[index].stored = nil
        } else {
            cards.removeAll { $0.id == card.id }
        }
    }

    private func saveRemembered() {
        do {
            let data = try JSONEncoder().encode(remembered)
            UserDefaults.standard.set(data, forKey: Self.rememberedKey)
        } catch {
            log("viewer: could not save remembered devices: \(error)")
        }
    }

    // MARK: - One primary action per card

    /// Click on a card: open a known device, or add a nearby one first.
    func activate(_ card: DeviceCard, sendingFiles: Bool = false) {
        let tapped = CACurrentMediaTime()
        if card.isFilesOnly || (sendingFiles && card.phase != .open), let device = MacDrop.device(for: card) {
            MacDrop.pickPhoto(for: device)
            return
        }
        if card.isFilesOnly { return }
        filesFor = sendingFiles ? card.id : nil
        switch card.phase {
        case .pairing, .connecting, .waking: return
        case .open:
            window?.show()
            if sendingFiles { chooseAndSendFiles() }
            return
        default: break
        }
        if card.isLoginWindow {
            setPhase(.failed(L("card.login_window_hint", "Open it after someone signs in")), for: card.id)
            return
        }
        if card.opensThisMacOnly {
            setPhase(
                .failed(LF("card.open_from_there", "Open Oyna on %@ to use this Mac or to show its screen here.", card.displayName)),
                for: card.id
            )
            return
        }
        if card.isKnown {
            if !card.isNearby && !card.direct {
                if card.stored?.canWake == true {
                    wake(card)
                    return
                }
                setPhase(
                    .failed(LF("card.not_sharing", "%@ isn't sharing right now. Turn on sharing there to connect.", card.name)),
                    for: card.id
                )
                return
            }
            connect(card, tapped: tapped)
        } else {
            pair(card)
        }
    }

    func pair(_ card: DeviceCard) {
        pairingCardID = card.id
        pairingPeerName = nil
        pairingLocalChoice = nil
        pairingNotice = nil
        setPhase(.pairing, for: card.id)
        let bridge = PairingEventsBridge()
        bridge.onRequest = { [weak self] peer, digits, shapes, colors in
            Task { @MainActor in
                let trimmed = peer.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                    self?.pairingPeerName = trimmed
                }
                self?.pairing = ViewerPairingPrompt(peerName: peer, digits: digits,
                                                    shapes: shapes, colors: colors)
            }
        }
        bridge.onResult = { [weak self] outcome in
            Task { @MainActor in self?.pairingResult(outcome) }
        }
        let localName = TrustedDeviceStore.deviceName(at: deviceDirectoryURL)
        do {
            pairingAttempt = try ViewerPairing.start(
                config: PairingConfig(host: card.host, port: card.port,
                                      deviceDir: deviceDirectory, instanceName: localName),
                events: bridge
            )
        } catch {
            pairingCardID = nil
            log("viewer: pairing start failed: \(error)")
            setPhase(.failed(L("card.add_failed", "Couldn't reach it. Is Oyna open there?")), for: card.id)
        }
    }

    func answerPairing(_ choice: OynaHostFfi.PairingChoice) {
        log("viewer: pairing answer \(choice), attempt=\(pairingAttempt != nil)")
        pairingLocalChoice = choice
        pairingAttempt?.answer(choice: choice)
        pairingAttempt = nil
        pairing = nil
    }

    private func pairingResult(_ outcome: OynaHostFfi.PairingOutcome) {
        log("viewer: pairing result \(outcome)")
        let localChoice = pairingLocalChoice
        pairingLocalChoice = nil
        pairingAttempt = nil
        pairing = nil
        let authenticatedPeer = pairingPeerName
        pairingPeerName = nil
        guard let id = pairingCardID, let card = cards.first(where: { $0.id == id }) else { return }
        pairingCardID = nil
        let trimmedPeer = authenticatedPeer?.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedName = (trimmedPeer?.isEmpty == false ? trimmedPeer! : card.name)
        switch outcome {
        case .paired:
            if case .acceptMine = localChoice {
                let notice = L("pair_sheet.mismatch_notice", "Saved. The other person did not add it to My Devices.")
                pairingNotice = notice
                Announce.say(notice)
            }
            finishPairedCard(card, as: resolvedName, tier: .saved)
        case .pairedMine:
            finishPairedCard(card, as: resolvedName, tier: .mine)
        case .pairedOnce:
            // Just this once: not remembered and not listed. Open it now; the
            // next visit compares a new code.
            log("viewer: paired with \(resolvedName) just this once")
            Announce.say(LF("card.once_announce", "Connecting to %@ just this once", resolvedName))
            setPhase(.idle, for: card.id)
            if let fresh = cards.first(where: { $0.id == id }) { connect(fresh) }
        case .declined:
            setPhase(.failed(L("card.codes_differed", "The codes were different. Nothing was added.")), for: id)
        case .failed(let detail):
            log("viewer: pairing failed: \(detail)")
            setPhase(.failed(L("card.add_failed", "Couldn't reach it. Is Oyna open there?")), for: id)
        }
    }

    private func finishPairedCard(_ card: DeviceCard, as resolvedName: String, tier: DeviceTier) {
        remember(card, as: resolvedName, tier: tier)
        justAdded = resolvedName
        // Clear it after the Bloom so reopening the window doesn't replay it.
        Task { @MainActor [weak self] in
            do { try await Task.sleep(nanoseconds: 2_000_000_000) } catch { return }
            if self?.justAdded == resolvedName { self?.justAdded = nil }
        }
        Announce.say(LF("card.added_announce", "%@ added", resolvedName))
        setPhase(.idle, for: resolvedName)
        if let fresh = cards.first(where: { $0.id == resolvedName }) { connect(fresh) }
    }

    /// My Devices share the clipboard both ways (native-experience.md): coming
    /// back to the session sends what was copied on this Mac, and leaving it
    /// asks the other device for what was copied there.
    func syncClipboard(windowIsKey: Bool) {
        guard let session else { return }
        if windowIsKey {
            guard localPictureCopy != NSPasteboard.general.changeCount else { return }
            guard let text = NSPasteboard.general.string(forType: .string), !text.isEmpty else {
                // Off the main thread: it is encoded first. The library skips a
                // picture the other device has already.
                Task.detached { [weak self] in
                    guard session.sendClipboardPicture(again: false) else { return }
                    await self?.sharedClipboardPicture()
                }
                return
            }
            guard text != lastClipboardText else { return }
            lastClipboardText = text
            do {
                try session.sendClipboard(text: text)
            } catch {
                log("viewer: clipboard not sent: \(error)")
            }
        } else {
            session.refreshClipboard()
        }
    }

    /// Both clipboards hold a picture now, so the last text is no longer what
    /// the two share.
    func sharedClipboardPicture() {
        lastClipboardText = nil
    }

    func receiveClipboard(_ text: String) {
        // Empty means nothing to paste over there; keep what is here.
        guard !text.isEmpty, text != lastClipboardText else { return }
        lastClipboardText = text
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    private var hoverCardID: String?
    private var hoverDelay: Task<Void, Never>?

    // Only warm an already authenticated, preview-capable My Device.
    // The viewer runtime checks power, bounds the standby lifetime and
    // verifies the full request and identity again when connecting.
    func hover(_ card: DeviceCard, inside: Bool) {
        guard inside else {
            if hoverCardID == card.id { endHover() }
            return
        }
        endHover()
        guard CardPreviews.isEligible(card), !card.isLoginWindow, !card.opensThisMacOnly,
              previewImages[card.id] != nil, window == nil, listeningName == nil else { return }
        hoverCardID = card.id
        hoverDelay = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(120)) } catch { return }
            guard let self, self.hoverCardID == card.id, self.window == nil, self.listeningName == nil,
                  self.cards.contains(card), self.previewImages[card.id] != nil else { return }
            let config = self.viewerConfig(card, auth: .device)
            self.hoverDelay = Task.detached(priority: .userInitiated) {
                guard !Task.isCancelled else { return }
                _ = try? preConnectHost(config: config)
            }
        }
    }

    private func endHover(keepReady: Bool = false) {
        guard hoverCardID != nil else { return }
        hoverCardID = nil
        hoverDelay?.cancel()
        hoverDelay = nil
        if !keepReady { cancelPreConnect() }
    }

    private func viewerConfig(_ card: DeviceCard, auth: ViewerAuth) -> ViewerConfig {
        let localName = TrustedDeviceStore.deviceName(at: deviceDirectoryURL)
        // Quality and codec are our job (§2): the host picks the final values.
        return ViewerConfig(
            host: card.host, port: card.port, deviceDir: deviceDirectory, instanceName: localName,
            auth: auth, width: 2560, height: 1440, fps: 60, bitrateKbps: 20_000, codec: 2, udp: true
        )
    }

    /// `oneOff` asks for a single visit without pairing: the other person
    /// answers there, it starts view only, and nothing is saved.
    func connect(_ card: DeviceCard, pinnedCode: String? = nil, oneOff: Bool = false,
                 tapped: CFTimeInterval? = nil) {
        let startup = FirstFrameTrace(start: tapped ?? CACurrentMediaTime(), fromCard: tapped != nil)
        stopListening()
        // One person watches one screen. A second click brings the open
        // session forward rather than opening a second one.
        if window != nil {
            if openCardID == card.id { window?.show(); return }
            disconnect()
        }
        let code = pinnedCode?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let auth: ViewerAuth = oneOff ? .oneOff : (code.isEmpty ? .device : .pinned(code: code))
        endHover(keepReady: !oneOff && code.isEmpty && hoverCardID == card.id)
        let config = viewerConfig(card, auth: auth)
        let id = card.id
        let controller = ViewerWindowController(deviceName: card.displayName) { [weak self] closing in
            guard self?.window === closing else { return }
            self?.session?.close()
            self?.sessionEnded()
        }
        controller.onSendFiles = { [weak self] in self?.chooseAndSendFiles() }
        let mine = card.isMine
        controller.onPictureCopy = { [weak self] in self?.localPictureCopy = $0 }
        controller.onKeyChange = { [weak self] isKey in
            guard mine else { return }
            self?.syncClipboard(windowIsKey: isKey)
        }
        if oneOff { controller.waitForVisit() }
        window = controller
        openCardID = id
        controller.renderer.beginStartup(startup)
        let bridge = ViewerEventsBridge(renderer: controller.renderer, audio: controller.audio,
                                        model: self, window: controller)
        setPhase(.connecting, for: id)
        Task.detached { [weak self] in
            do {
                startup.mark(.open)
                let session: RemoteSession
                do {
                    session = try RemoteSession.connect(config: config, events: bridge)
                } catch where String(describing: error).contains("could not start the requested codec") {
                    guard await MainActor.run(body: { self?.window === controller }) else { return }
                    var fallback = config
                    fallback.codec = 1 // H.264, same peer and authentication
                    session = try RemoteSession.connect(config: fallback, events: bridge)
                }
                await MainActor.run {
                    // The person may have closed this window or picked another
                    // computer while the host was deciding a connection request.
                    guard let self, self.window === controller else {
                        session.close()
                        return
                    }
                    self.session = session
                    // My Devices share the clipboard without asking: the host
                    // sends every copy while the session is open. A host that
                    // did not offer it ignores the switch.
                    if mine { session.setClipboardSync(on: true) }
                    self.setPhase(.open, for: id)
                    self.markUsed(id)
                    self.offerHandoff(for: id)
                    controller.bind(session: session)
                    controller.renderer.askForKeyframes { [weak session] in session?.requestKeyframe() }
                    if self.filesFor == id {
                        self.filesFor = nil
                        self.chooseAndSendFiles()
                    }
                }
            } catch {
                await MainActor.run {
                    guard let self, self.window === controller else { return }
                    log("viewer: connect failed: \(error)")
                    let message = Self.connectFailureMessage(for: error, oneOff: oneOff)
                    self.setPhase(.failed(message), for: id)
                    self.openCardID = nil
                    controller.showFailure(message)
                }
            }
        }
        // Window ordering and layout can overlap the network handshake.
        controller.show()
    }

    /// Says what probably happened, from what the connection actually did. A
    /// device that accepted the connection but never answered is awake and
    /// reachable: it is waiting for a person (a Windows Hello or consent prompt),
    /// and "asleep or on another network" sent people looking in the wrong place.
    static func connectFailureMessage(for error: Error, oneOff: Bool = false) -> String {
        let text = "\(error)".lowercased()
        if text.contains("did not answer the handshake") {
            return L("card.waiting_for_other",
                     "The other device is awake but didn't answer. It may be waiting for someone to approve on it. Try again.")
        }
        // A refused visit is an answer; a refused socket means nothing is sharing there.
        if oneOff {
            return text.contains("refused the session")
                ? L("card.visit_refused", "They didn't allow it.")
                : L("card.not_reachable", "Couldn't open it. It may be asleep or on another network.")
        }
        if text.contains("refused") || text.contains("not trusted") || text.contains("invalid peer certificate") {
            return L("card.refused",
                     "The other device didn't accept this connection. Add it again from its Devices page.")
        }
        return L("card.not_reachable",
                 "Couldn't open it. It may be asleep or on another network.")
    }

    // MARK: - Handoff

    /// Lets the person pick the same device up on their iPhone or iPad. Only
    /// paired devices are offered, because the other side opens a device only
    /// through its own pairing.
    private func offerHandoff(for id: String) {
        handoff?.invalidate()
        handoff = nil
        guard let card = cards.first(where: { $0.id == id }), let deviceID = card.deviceID else { return }
        let activity = NSUserActivity(activityType: DeviceHandoff.activityType)
        activity.title = card.displayName
        activity.addUserInfoEntries(from: DeviceHandoff.userInfo(deviceID: deviceID, name: card.displayName))
        activity.isEligibleForHandoff = true
        activity.becomeCurrent()
        handoff = activity
    }

    /// A device handed over from another Apple device. Opens it when this Mac
    /// already has it paired; otherwise says how to add it.
    func continueHandoff(deviceID: String, name: String) {
        refreshStoredDevices()
        if let card = cards.first(where: { $0.deviceID == deviceID }) {
            activate(card)
            return
        }
        status = name.isEmpty
            ? L("handoff.not_paired", "That device isn't paired with this Mac yet. Add it here first.")
            : LF("handoff.not_paired_named", "%@ isn't paired with this Mac yet. Add it here first.", name)
    }

    /// Rig diagnostic: `OYNA_OPEN_DEVICE=<part of a name>` opens that paired
    /// device once it is seen, so a session can be watched without a person.
    func openForRig() {
        guard let wanted = ProcessInfo.processInfo.environment["OYNA_OPEN_DEVICE"], !wanted.isEmpty else { return }
        Task { @MainActor in
            for _ in 0..<120 {
                if let card = cards.first(where: { $0.stored != nil && $0.isNearby && !$0.isFilesOnly && $0.displayName.localizedCaseInsensitiveContains(wanted) }) {
                    return activate(card)
                }
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    /// Opens a screen another device just asked to show here, after a yes.
    func openShown(host: String, port: UInt16, peer: DropPeer) {
        let stored = (myDevices + savedDevices).first { $0.publicKey == peer.publicKey }
        var card = cards.first { $0.stored?.publicKey == peer.publicKey }
            ?? DeviceCard(name: peer.name, host: host, port: port, role: "host", tier: stored?.tier, stored: stored, isNearby: true)
        card.host = host
        card.port = port
        connect(card)
    }

    /// Developer path (N6): an address that discovery cannot see.
    func connect(address: String, pinnedCode: String, oneOff: Bool = false) {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        var host = trimmed
        var port: UInt16 = EngineConfiguration.defaultPort
        if let colon = trimmed.lastIndex(of: ":"), trimmed.firstIndex(of: ":") == colon,
           let parsed = UInt16(trimmed[trimmed.index(after: colon)...]), parsed != 0 {
            host = String(trimmed[..<colon])
            port = parsed
        }
        let existing = cards.first { $0.host == host && $0.port == port }
        let card = existing ?? DeviceCard(name: trimmed, host: host, port: port, role: "host",
                                          tier: nil, stored: nil, direct: true, isNearby: false)
        if existing == nil {
            guard !cards.contains(where: { $0.id == card.id }) else { return }
            cards.append(card)
        }
        if oneOff {
            connect(card, oneOff: true)
        } else if card.isKnown || !pinnedCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            connect(card, pinnedCode: pinnedCode)
        } else {
            pair(card)
        }
    }

    func disconnect() {
        stopListening()
        session?.close()
        window?.closeFromModel()
        sessionEnded()
    }

    fileprivate func sessionEnded(in controller: ViewerWindowController) {
        guard window === controller else { return }
        sessionEnded()
    }

    private func sessionEnded() {
        handoff?.invalidate()
        handoff = nil
        if let openCardID { setPhase(.idle, for: openCardID) }
        session = nil
        openCardID = nil
        window = nil
    }

    /// Pick files to send to the open device; the same path as dropping them
    /// on the session window, for people who would rather click than drag.
    func chooseAndSendFiles() {
        guard let session, let window else {
            status = L("devices.open_first", "Open one of your devices first, then send files to it.")
            return
        }
        let panel = NSOpenPanel()
        panel.title = LF("files.send_to", "Send files to %@", connectedName ?? "")
        panel.prompt = L("files.send", "Send")
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.begin { response in
            guard response == .OK, !panel.urls.isEmpty else { return }
            Task { @MainActor in window.send(panel.urls, over: session) }
        }
    }
}

/// Bridges the Rust callbacks to the main thread. Video goes straight to the
/// renderer's queue; everything else is UI state.
final class ViewerEventsBridge: ViewerEvents, @unchecked Sendable {
    private let renderer: ViewerRenderer
    private let audio: ViewerAudioPlayer
    private weak var model: ViewerModel?
    private weak var window: ViewerWindowController?

    init(
        renderer: ViewerRenderer,
        audio: ViewerAudioPlayer,
        model: ViewerModel,
        window: ViewerWindowController
    ) {
        self.renderer = renderer
        self.audio = audio
        self.model = model
        self.window = window
    }

    func onInfo(info: ViewerStreamInfo) {
        renderer.configure(
            codec: OynaStreamCore.VideoCodec(rawValue: info.codec) ?? .hevc,
            fps: Int(info.fps),
            width: Int(info.width),
            height: Int(info.height)
        )
        Task { @MainActor [weak self] in
            self?.window?.update(info)
        }
    }

    private let dumpEnabled = ProcessInfo.processInfo.environment["OYNA_VIEWER_DUMP"] != nil

    func onVideo(data: Data, ptsUs: UInt64, keyframe: Bool) {
        if dumpEnabled {
            dump(data)
        }
        renderer.push(data, ptsUs: ptsUs, keyframe: keyframe)
    }

    /// Rig diagnostic: `OYNA_VIEWER_DUMP=1` writes the Annex-B stream to
    /// /tmp/oyna-viewer.hevc so the decoder can be checked separately.
    private static let dumpLock = NSLock()
    private static var dumped = 0
    private func dump(_ data: Data) {
        Self.dumpLock.lock()
        defer { Self.dumpLock.unlock() }
        guard Self.dumped < 8_000_000 else { return }
        let url = URL(fileURLWithPath: "/tmp/oyna-viewer.hevc")
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            FileManager.default.createFile(atPath: url.path, contents: data)
        }
        Self.dumped += data.count
    }

    private var audioPackets: UInt64 = 0

    func onAudio(
        data: Data,
        ptsUs: UInt64,
        sampleRate: UInt32,
        channels: UInt8,
        encoding: UInt8,
        samplesPerFrame: UInt16
    ) {
        audioPackets += 1
        if audioPackets <= 3 || audioPackets.isMultiple(of: 500) {
            log("viewer: onAudio #\(audioPackets) bytes=\(data.count) encoding=\(encoding) rate=\(sampleRate) ch=\(channels)")
        }
        // 1 is PCM: the FFI decoded the host's Opus packet. 2 would be raw
        // Opus, which only reaches a shell that asked for it.
        guard encoding == 1 else { return }
        audio.play(data, sampleRate: sampleRate, channels: channels)
    }

    func onClipboard(text: String) {
        Task { @MainActor [weak self] in
            self?.model?.receiveClipboard(text)
        }
    }

    func onClipboardPicture() {
        Task { @MainActor [weak self] in
            self?.model?.sharedClipboardPicture()
        }
    }

    func onNotice(text: String) {
        Task { @MainActor [weak self] in
            // The engine speaks English; this is the one notice it sends.
            self?.window?.setStatus(text == "Using a slower connection"
                ? L("session.slower_connection", "Using a slower connection") : text)
        }
    }

    func onResume(text: String) {
        Task { @MainActor [weak self] in
            self?.window?.setStatus(text)
        }
    }

    func onClosed(reason: String) {
        audio.stop()
        Task { @MainActor [weak self] in
            guard let self, let window else { return }
            window.showClosed(reason)
            model?.sessionEnded(in: window)
        }
    }
}

final class PairingEventsBridge: PairingEvents, @unchecked Sendable {
    var onRequest: ((String, String, [UInt8], [UInt8]) -> Void)?
    var onResult: ((OynaHostFfi.PairingOutcome) -> Void)?

    func onRequest(peerName: String, digits: String, shapes: Data, colors: Data) {
        onRequest?(peerName, digits, [UInt8](shapes), [UInt8](colors))
    }

    func onResult(outcome: OynaHostFfi.PairingOutcome) {
        onResult?(outcome)
    }
}

private final class ListeningBridge: ListenEvents, @unchecked Sendable {
    @MainActor var ended: () -> Void = {}
    private let player = ViewerAudioPlayer(diagnose: { log($0) })
    private let lock = NSLock()
    private var stopped = false

    func onPcm(data: Data) {
        lock.withLock {
            if !stopped { player.play(data, sampleRate: 48_000, channels: 2) }
        }
    }

    func onEnd() { Task { @MainActor in ended() } }

    func stop() {
        lock.withLock {
            stopped = true
            player.stop()
        }
    }
}
