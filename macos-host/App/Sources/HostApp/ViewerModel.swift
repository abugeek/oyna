import AppKit
import OynaHostFfi
import OynaHostKit
import OynaStreamCore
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

    /// Stable across address changes: the name the device advertises.
    var id: String { name }
    let name: String
    var host: String
    var port: UInt16
    var role: String
    /// Which stored tier this device belongs to, or `nil` when it is only nearby.
    var tier: DeviceTier?
    /// Matching stored record from the core trust store, if available.
    var stored: TrustedDevice?
    /// Seen in the last scan.
    var isNearby: Bool
    var phase: Phase = .idle
    /// When a session to it last opened on this Mac; nil when never.
    var lastUsed: Date?

    var isKnown: Bool { tier != nil }
    var isMine: Bool { tier == .mine }
    var isSaved: Bool { tier == .saved }
    var isLoginWindow: Bool { role == "loginwindow" }
    /// A paired phone or tablet: it opens this Mac, but this Mac can't open it.
    var opensThisMacOnly: Bool { role == DeviceCard.viewerRole }

    /// The role of a card made for a paired device that never advertises
    /// itself, because it only connects to this Mac.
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
        if opensThisMacOnly {
            return L("card.opens_this_mac", "Paired · Opens this Mac from there")
        }
        let state: String
        if !isNearby {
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
    /// A short line under the grid for things that are not about one card.
    @Published var status = ""
    @Published private(set) var hasScannedOnce = false
    @Published private(set) var openCardID: String?
    /// Plays the Bloom once when a device is added.
    @Published var justAdded: String?

    private(set) var session: RemoteSession?
    private var pairingAttempt: ViewerPairing?
    private var pairingCardID: String?
    private var pairingPeerName: String?
    private var pairingLocalChoice: OynaHostFfi.PairingChoice?
    private var window: ViewerWindowController?
    private var isScanning = false
    private var scanTimer: Timer?
    private var remembered: [RememberedDevice] = []
    /// The text both sides last agreed on, so a clipboard sync never echoes.
    private var lastClipboardText: String?
    private var lastFound: [DiscoveredHost] = []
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
        refreshStoredDevices()
    }

    // MARK: - Stored device management (Task 27)

    func refreshStoredDevices() {
        let dir = deviceDirectoryURL
        do {
            myDevices = try TrustedDeviceStore.myDevices(at: dir)
            savedDevices = try TrustedDeviceStore.savedDevices(at: dir)
            staleMyDevices = try TrustedDeviceStore.staleMyDevices(at: dir)
            myDevicesSoftCap = TrustedDeviceStore.myDevicesSoftCap(at: dir)
            deviceActionError = nil
        } catch {
            log("viewer: could not load stored devices: \(error)")
        }
        fillRememberedIDs()
        merge(lastFound)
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
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            try? await Task.sleep(for: .seconds(1))
            guard let card = cards.first(where: { $0.id == id }), card.phase == .waking else { return }
            if card.isNearby {
                setPhase(.idle, for: id)
                connect(card)
                return
            }
            scan()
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

    /// Scans now and every few seconds while a list of devices is on screen
    /// (the window or the menu-bar popover); counted, so either can close.
    private var watchers = 0

    func startWatching() {
        watchers += 1
        refreshStoredDevices()
        scan()
        guard scanTimer == nil else { return }
        scanTimer?.invalidate()
        scanTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.scan() }
        }
    }

    private func refreshPreviews() {
        if previews.onChange == nil {
            previews.onChange = { [weak self] in
                guard let self else { return }
                self.previewImages = self.previews.images
            }
        }
        previews.refresh(cards: cards, openCardID: openCardID, deviceDir: deviceDirectory,
                         instanceName: TrustedDeviceStore.deviceName(at: deviceDirectoryURL))
    }

    func stopWatching() {
        watchers = max(0, watchers - 1)
        guard watchers == 0 else { return }
        scanTimer?.invalidate()
        scanTimer = nil
    }

    func scan() {
        guard !isScanning else { return }
        isScanning = true
        Task.detached { [weak self] in
            let found = discoverHosts(timeoutMs: 1_400)
            await MainActor.run {
                guard let self else { return }
                self.isScanning = false
                self.hasScannedOnce = true
                self.lastFound = found
                self.merge(found)
                self.refreshPreviews()
            }
        }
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
                isNearby: false,
                lastUsed: device.lastUsed
            )
            if let old = previous[card.id], old.phase == .open || old.phase == .connecting || old.phase == .waking {
                card.phase = old.phase
            }
            next.append(card)
        }
        // Paired devices that nothing above found. Phones and tablets never
        // advertise themselves (they only open this Mac), and a computer that
        // paired by connecting here is not in `remembered`; without this they
        // were paired but never listed.
        for device in myDevices + savedDevices where !next.contains(where: { Self.card($0, matches: device) }) {
            next.append(DeviceCard(
                name: device.name,
                host: "",
                port: 0,
                role: Self.isComputer(device) ? "host" : DeviceCard.viewerRole,
                tier: device.tier,
                stored: device,
                isNearby: false
            ))
        }
        // My Devices first, then Saved, then nearby ones; the last used first
        // inside each group, then by name.
        next.sort { lhs, rhs in
            let lhsRank = lhs.isMine ? 0 : (lhs.isSaved ? 1 : 2)
            let rhsRank = rhs.isMine ? 0 : (rhs.isSaved ? 1 : 2)
            if lhsRank != rhsRank { return lhsRank < rhsRank }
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

    /// Phones and tablets only ever open other devices; everything else can
    /// share its screen, so this Mac may find it nearby later.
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
        if remembered.contains(where: { $0.name == resolvedName }) {
            updateRemembered(name: resolvedName, host: card.host, port: card.port)
        } else {
            remembered.append(RememberedDevice(name: resolvedName, host: card.host, port: card.port))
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
        remembered.removeAll { $0.name == card.name }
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
    func activate(_ card: DeviceCard) {
        switch card.phase {
        case .pairing, .connecting, .waking: return
        case .open:
            window?.show()
            return
        default: break
        }
        if card.isLoginWindow {
            setPhase(.failed(L("card.login_window_hint", "Open it after someone signs in")), for: card.id)
            return
        }
        if card.opensThisMacOnly {
            setPhase(
                .failed(LF("card.open_from_there", "Open Oyna on %@ to use this Mac.", card.displayName)),
                for: card.id
            )
            return
        }
        if card.isKnown {
            if !card.isNearby {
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
            connect(card)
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
            guard let text = NSPasteboard.general.string(forType: .string),
                  !text.isEmpty, text != lastClipboardText else { return }
            lastClipboardText = text
            do {
                try session.sendClipboard(text: text)
            } catch {
                log("viewer: clipboard not sent: \(error)")
            }
        } else {
            session.requestClipboard()
        }
    }

    func receiveClipboard(_ text: String) {
        guard text != lastClipboardText else { return }
        lastClipboardText = text
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    func connect(_ card: DeviceCard, pinnedCode: String? = nil) {
        // One person watches one screen. A second click brings the open
        // session forward rather than opening a second one.
        if session != nil {
            if openCardID == card.id { window?.show(); return }
            disconnect()
        }
        let code = pinnedCode?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let auth: ViewerAuth = code.isEmpty ? .device : .pinned(code: code)
        let localName = TrustedDeviceStore.deviceName(at: deviceDirectoryURL)
        // Quality and codec are our job (§2): the host picks the final values.
        let config = ViewerConfig(
            host: card.host, port: card.port, deviceDir: deviceDirectory, instanceName: localName,
            auth: auth, width: 2560, height: 1440, fps: 60, bitrateKbps: 20_000, codec: 2, udp: true
        )
        let id = card.id
        let controller = ViewerWindowController(deviceName: card.displayName) { [weak self] in
            self?.session?.close()
            self?.sessionEnded()
        }
        controller.onSendFiles = { [weak self] in self?.chooseAndSendFiles() }
        let mine = card.isMine
        controller.onKeyChange = { [weak self] isKey in
            guard mine else { return }
            self?.syncClipboard(windowIsKey: isKey)
        }
        window = controller
        openCardID = id
        controller.show()
        let bridge = ViewerEventsBridge(renderer: controller.renderer, audio: controller.audio,
                                        model: self, window: controller)
        setPhase(.connecting, for: id)
        Task.detached { [weak self] in
            do {
                let session = try RemoteSession.connect(config: config, events: bridge)
                await MainActor.run {
                    guard let self else { return }
                    self.session = session
                    // My Devices share the clipboard without asking: the host
                    // sends every copy while the session is open. A host that
                    // did not offer it ignores the switch.
                    if mine { session.setClipboardSync(on: true) }
                    self.setPhase(.open, for: id)
                    self.markUsed(id)
                    self.offerHandoff(for: id)
                    controller.bind(session: session)
                }
            } catch {
                await MainActor.run {
                    guard let self else { return }
                    log("viewer: connect failed: \(error)")
                    let message = Self.connectFailureMessage(for: error)
                    self.setPhase(.failed(message), for: id)
                    self.openCardID = nil
                    controller.showFailure(message)
                }
            }
        }
    }

    /// Says what probably happened, from what the connection actually did. A
    /// device that accepted the connection but never answered is awake and
    /// reachable: it is waiting for a person (a Windows Hello or consent prompt),
    /// and "asleep or on another network" sent people looking in the wrong place.
    static func connectFailureMessage(for error: Error) -> String {
        let text = "\(error)".lowercased()
        if text.contains("did not answer the handshake") {
            return L("card.waiting_for_other",
                     "The other device is awake but didn't answer. It may be waiting for someone to approve on it. Try again.")
        }
        if text.contains("refused") || text.contains("not trusted") {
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

    /// Developer path (N6): an address that discovery cannot see.
    func connect(address: String, pinnedCode: String) {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        var host = trimmed
        var port: UInt16 = EngineConfiguration.defaultPort
        if let colon = trimmed.lastIndex(of: ":"), trimmed.firstIndex(of: ":") == colon,
           let parsed = UInt16(trimmed[trimmed.index(after: colon)...]), parsed != 0 {
            host = String(trimmed[..<colon])
            port = parsed
        }
        let card = DeviceCard(name: host, host: host, port: port, role: "host",
                              tier: .saved, stored: nil, isNearby: true)
        if !cards.contains(where: { $0.id == card.id }) { cards.append(card) }
        connect(card, pinnedCode: pinnedCode)
    }

    func disconnect() {
        session?.close()
        window?.closeFromModel()
        sessionEnded()
    }

    func sessionEnded() {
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

    func onVideo(data: Data, ptsUs: UInt64, keyframe: Bool) {
        if ProcessInfo.processInfo.environment["OYNA_VIEWER_DUMP"] != nil {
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

    func onNotice(text: String) {
        Task { @MainActor [weak self] in
            self?.window?.setStatus(text)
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
            self?.window?.showClosed(reason)
            self?.model?.sessionEnded()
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
