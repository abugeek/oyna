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
    /// Paired before (opens in one tap); otherwise it is a "Nearby" card.
    var isKnown: Bool
    /// Seen in the last scan.
    var isNearby: Bool
    var phase: Phase = .idle

    var isLoginWindow: Bool { role == "loginwindow" }

    /// The one status line under the name (§3: no addresses, no protocol words).
    var statusLine: String {
        switch phase {
        case .pairing: return L("card.pairing", "Checking the code…")
        case .connecting: return L("card.opening", "Opening…")
        case .open: return L("card.open", "Open in a window")
        case .failed(let message): return message
        case .unreachable, .idle: break
        }
        if !isNearby {
            return L("card.unreachable", "Turned off or on another network")
        }
        if isLoginWindow { return L("card.login_window", "At the login window") }
        return isKnown ? L("card.ready", "Ready") : L("card.nearby", "New device nearby · Click to add")
    }
}

/// A device this Mac paired with, kept so its card stays when it is away.
private struct RememberedDevice: Codable, Hashable {
    let name: String
    var host: String
    var port: UInt16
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
    @Published var pairing: ViewerPairingPrompt?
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
    private var window: ViewerWindowController?
    private var isScanning = false
    private var scanTimer: Timer?
    private var remembered: [RememberedDevice] = []

    private static let rememberedKey = "rememberedDevices"

    var deviceDirectory: String {
        HostIdentity.defaultDeviceDirectory().path
    }

    var connectedName: String? {
        guard let openCardID else { return nil }
        return cards.first { $0.id == openCardID }?.name
    }

    init() {
        if let data = UserDefaults.standard.data(forKey: Self.rememberedKey),
           let decoded = try? JSONDecoder().decode([RememberedDevice].self, from: data) {
            remembered = decoded
        }
        cards = remembered.map {
            DeviceCard(name: $0.name, host: $0.host, port: $0.port, role: "host",
                       isKnown: true, isNearby: false)
        }
    }

    // MARK: - Lists update by themselves (§3: no Refresh)

    /// Scans now and every few seconds while a list of devices is on screen
    /// (the window or the menu-bar popover); counted, so either can close.
    private var watchers = 0

    func startWatching() {
        watchers += 1
        scan()
        guard scanTimer == nil else { return }
        scanTimer?.invalidate()
        scanTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.scan() }
        }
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
                self.merge(found)
            }
        }
    }

    private func merge(_ found: [DiscoveredHost]) {
        var next: [DeviceCard] = []
        let previous = Dictionary(cards.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        for host in found {
            let known = host.paired || remembered.contains { $0.name == host.name }
            var card = DeviceCard(name: host.name, host: host.host, port: host.port, role: host.role,
                                  isKnown: known, isNearby: true)
            if let old = previous[card.id] { card.phase = old.phase == .unreachable ? .idle : old.phase }
            if known { updateRemembered(name: host.name, host: host.host, port: host.port) }
            next.append(card)
        }
        for device in remembered where !next.contains(where: { $0.name == device.name }) {
            var card = DeviceCard(name: device.name, host: device.host, port: device.port, role: "host",
                                  isKnown: true, isNearby: false)
            if let old = previous[card.id], old.phase == .open || old.phase == .connecting {
                card.phase = old.phase
            }
            next.append(card)
        }
        // Your devices first, then nearby ones; stable by name inside each group.
        next.sort { lhs, rhs in
            if lhs.isKnown != rhs.isKnown { return lhs.isKnown }
            return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
        }
        if next != cards { cards = next }
    }

    private func setPhase(_ phase: DeviceCard.Phase, for id: String) {
        guard let index = cards.firstIndex(where: { $0.id == id }) else { return }
        cards[index].phase = phase
    }

    private func remember(_ card: DeviceCard, as authenticatedName: String? = nil) {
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
        if let index = cards.firstIndex(where: { $0.id == card.id }) {
            if resolvedName == card.name {
                cards[index].isKnown = true
            } else {
                cards[index] = DeviceCard(
                    name: resolvedName,
                    host: card.host,
                    port: card.port,
                    role: card.role,
                    isKnown: true,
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

    /// Removes the card's memory on this Mac. The trust itself is managed in
    /// Settings → Trusted devices.
    func forget(_ card: DeviceCard) {
        remembered.removeAll { $0.name == card.name }
        saveRemembered()
        if card.isNearby, let index = cards.firstIndex(where: { $0.id == card.id }) {
            cards[index].isKnown = false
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
        case .pairing, .connecting: return
        case .open:
            window?.show()
            return
        default: break
        }
        if card.isLoginWindow {
            setPhase(.failed(L("card.login_window_hint", "Open it after someone signs in")), for: card.id)
            return
        }
        if card.isKnown {
            connect(card)
        } else {
            pair(card)
        }
    }

    func pair(_ card: DeviceCard) {
        pairingCardID = card.id
        pairingPeerName = nil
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
        do {
            pairingAttempt = try ViewerPairing.start(
                config: PairingConfig(host: card.host, port: card.port,
                                      deviceDir: deviceDirectory, instanceName: DeviceName.thisMac),
                events: bridge
            )
        } catch {
            log("viewer: pairing start failed: \(error)")
            setPhase(.failed(L("card.add_failed", "Couldn't reach it. Is Oyna open there?")), for: card.id)
        }
    }

    func answerPairing(_ choice: PairingChoice) {
        log("viewer: pairing answer \(choice), attempt=\(pairingAttempt != nil)")
        pairingAttempt?.answer(choice: choice)
        pairingAttempt = nil
        pairing = nil
    }

    private func pairingResult(_ outcome: PairingOutcome) {
        log("viewer: pairing result \(outcome)")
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
            remember(card, as: resolvedName)
            justAdded = resolvedName
            // Clear it after the Bloom so reopening the window doesn't replay it.
            Task { @MainActor [weak self] in
                do { try await Task.sleep(nanoseconds: 2_000_000_000) } catch { return }
                if self?.justAdded == resolvedName { self?.justAdded = nil }
            }
            Announce.say(LF("card.added_announce", "%@ added", resolvedName))
            // F2 → F3: the card becomes live and opens without another click.
            setPhase(.idle, for: resolvedName)
            if let fresh = cards.first(where: { $0.id == resolvedName }) { connect(fresh) }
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

    func connect(_ card: DeviceCard, pinnedCode: String? = nil) {
        // One person watches one screen. A second click brings the open
        // session forward rather than opening a second one.
        if session != nil {
            if openCardID == card.id { window?.show(); return }
            disconnect()
        }
        let code = pinnedCode?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let auth: ViewerAuth = code.isEmpty ? .device : .pinned(code: code)
        // Quality and codec are our job (§2): the host picks the final values.
        let config = ViewerConfig(
            host: card.host, port: card.port, deviceDir: deviceDirectory, instanceName: DeviceName.thisMac,
            auth: auth, width: 2560, height: 1440, fps: 60, bitrateKbps: 20_000, codec: 2, udp: true
        )
        let id = card.id
        let controller = ViewerWindowController(deviceName: card.name) { [weak self] in
            self?.session?.close()
            self?.sessionEnded()
        }
        controller.onSendFiles = { [weak self] in self?.chooseAndSendFiles() }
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
                    self.setPhase(.open, for: id)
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

    /// Developer path (N6): an address that discovery cannot see.
    func connect(address: String, pinnedCode: String) {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        var host = trimmed
        var port: UInt16 = 5901
        if let colon = trimmed.lastIndex(of: ":"), trimmed.firstIndex(of: ":") == colon,
           let parsed = UInt16(trimmed[trimmed.index(after: colon)...]), parsed != 0 {
            host = String(trimmed[..<colon])
            port = parsed
        }
        let card = DeviceCard(name: host, host: host, port: port, role: "host", isKnown: true, isNearby: true)
        if !cards.contains(where: { $0.id == card.id }) { cards.append(card) }
        connect(card, pinnedCode: pinnedCode)
    }

    func disconnect() {
        session?.close()
        window?.closeFromModel()
        sessionEnded()
    }

    func sessionEnded() {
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
        Task { @MainActor in
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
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
    var onResult: ((PairingOutcome) -> Void)?

    func onRequest(peerName: String, digits: String, shapes: Data, colors: Data) {
        onRequest?(peerName, digits, [UInt8](shapes), [UInt8](colors))
    }

    func onResult(outcome: PairingOutcome) {
        onResult?(outcome)
    }
}
