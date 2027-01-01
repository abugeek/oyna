import Combine
#if os(iOS)
import UIKit
#endif
import Foundation
import OSLog
import OynaStreamCore

/// A device this one knows that takes files, or a screen, right now.
public struct DropDevice: Identifiable, Equatable, Sendable {
    public var id: Data { key }
    public let key: Data
    public let name: String
    public let platform: Platform
    /// One of My Devices, not only Saved.
    let isMine: Bool
    let host: String
    let port: UInt16
}

/// Drop for one app: being found, finding others, and the moment itself.
///
/// Who may send is decided in Rust on the receiving side. This only shows what
/// it is told and passes the person's hand on.
@MainActor
public final class DropCenter: ObservableObject {
    /// My Devices and Saved that can be reached now, by name.
    @Published public private(set) var ready: [DropDevice] = []
    /// My Devices among them: a photo goes to these.
    public var nearby: [DropDevice] { ready.filter(\.isMine) }
    /// Opens another device's screen. Called only after the person's yes.
    public var openScreen: ((_ host: String, _ port: UInt16, _ peer: DropPeer) -> Void)?
    /// The Receiving row: My Devices and Saved, or off.
    @Published public var receives: Bool {
        didSet {
            UserDefaults.standard.set(!receives, forKey: Self.offKey)
            advertise()
        }
    }

    private static let offKey = "oyna.receiving.off"
    private let core: Core
    private let folder: URL
    private let platformWord: String
    /// Puts finished files where the person looks for them and says where.
    private let deliver: @MainActor ([URL]) async -> String
    private let network = DropNearby()
    private let radio = DropRadio()
    private let logger = Logger(subsystem: "oyna.abugeek", category: "drop")

    private var powerUpdates: Task<Void, Never>?
    private var readings: [Data: (ContinuousClock.Instant, UInt16)] = [:]

    private var lowPower: [Data: LowPowerWarning] = [:]

    func lastPower(_ key: Data) -> (UInt16, Int)? {
        guard let (when, reading) = readings[key] else { return nil }
        let seconds = when.duration(to: .now).components.seconds
        guard seconds < 86_400 else { return nil }
        return (reading, Int(seconds / 60))
    }

    func power(of device: DropDevice) async -> (UInt16, Bool)? {
        guard running, nearby.contains(device) else { return nil }
        if let (time, reading) = readings[device.key], time.duration(to: .now) < .seconds(60) {
            return (reading, false)
        }
        let core = core
        let reading = await Task.detached(priority: .utility) {
            try? core.readBattery(host: device.host, port: device.port, publicKey: device.key)
        }.value
        guard running, nearby.contains(device), !Task.isCancelled, let reading else { return nil }
        if let last = readings[device.key], last.0.duration(to: .now) > .seconds(180) {
            lowPower.removeValue(forKey: device.key)
        }
        readings[device.key] = (.now, reading)
        return (reading, lowPower[device.key, default: LowPowerWarning()].update(reading))
    }

    #if os(iOS)
    var camera: RequestedPhoto?
    #endif
    private var askingDevice = false

    func shared(_ device: DropDevice, item: String) async -> Data? {
        guard let source = nearby.first(where: { $0.key == device.key }) else { return nil }
        let core = core
        return await Task.detached {
            try? core.readShared(host: source.host, port: source.port, publicKey: source.key, item: item)
        }.value
    }

    @discardableResult
    func publish(_ device: DropDevice, mode: UInt8, name: String = "", data: Data = Data()) -> UInt8? {
        try? receiver?.publishShared(publicKey: device.key, mode: mode, name: name, data: data)
    }

    func ask(_ device: DropDevice, code: UInt8) async {
        guard !askingDevice, nearby.contains(device) else { return }
        askingDevice = true
        defer { askingDevice = false }
        let detail = NSLocalizedString("quick.a\(code)", comment: "") +
            ((9...11).contains(code) ? "\n" + say("quick.risk") : "")
        let yes = await withCheckedContinuation { reply in
            ActionPrompt.show(title: say("quick.target", device.name), detail: detail, button: say("quick.request")) {
                reply.resume(returning: $0)
            }
        }
        guard yes, running, nearby.contains(device) else { return }
        let core = core
        let ok = await Task.detached(priority: .userInitiated) {
            try? core.requestAction(host: device.host, port: device.port, publicKey: device.key, code: code)
        }.value
        if running { ActionPrompt.show(title: device.name, detail: say(ok == true ? "quick.ok" : "quick.no")) { _ in } }
    }

    private func handleAction(_ id: UInt64, peer: DropPeer, code: UInt8) {
        guard let receiver else { return }
        #if os(iOS)
        guard code == 12, camera == nil, moment == nil,
              let target = nearby.first(where: { $0.key == peer.publicKey }) else {
            receiver.answer(id: id, accept: false)
            return
        }
        let text = say("quick.camera", peer.name)
        #else
        guard (2...11).contains(code) else { receiver.answer(id: id, accept: false); return }
        let text = NSLocalizedString("quick.a\(code)", comment: "") + (code >= 9 ? "\n" + say("quick.risk") : "")
        #endif
        ActionPrompt.show(title: say("quick.from", peer.name), detail: text, button: say("quick.accept")) { [weak self] yes in
            guard let self, self.running, yes, receiver.claimAction(id: id) else {
                receiver.answer(id: id, accept: false)
                return
            }
            #if os(iOS)
            let camera = RequestedPhoto(target: target, center: self)
            self.camera = camera
            let accepted = camera.start()
            if !accepted { self.camera = nil }
            #else
            let accepted = ActionPrompt.execute(code)
            #endif
            receiver.answer(id: id, accept: accepted)
        }
    }

    private var running = false
    #if os(macOS)
    public var onClipboardReceiver: ((DropReceiver?, Bool) -> Void)?

    public func universalClipboard(_ key: Data) throws -> Bool {
        try core.universalClipboard(publicKey: key)
    }

    public func setUniversalClipboard(_ key: Data, on: Bool) throws {
        try core.setUniversalClipboard(publicKey: key, on: on)
    }

    private func updateClipboardPeers() {
        receiver?.setClipboardPeers(peers: nearby.compactMap {
            guard $0.platform == .macOs || $0.platform == .windows else { return nil }
            return ClipboardPeer(publicKey: $0.key, host: $0.host, port: $0.port)
        })
    }
    #endif

    private var receiver: DropReceiver? {
        didSet {
            #if os(macOS)
            if receiver == nil { onClipboardReceiver?(nil, false) }
            updateClipboardPeers()
            #endif
        }
    }
    private var spots: [DropSpot] = []
    private var resolving: Task<Void, Never>?
    private var ownID: Data?
    private var midnight: Task<Void, Never>?

    private var moment: DropMoment?
    private var window: DropWindow?
    private var closing: Task<Void, Never>?
    private var incoming: UInt64?
    /// Whose screen the question is about, when it is not about files.
    private var screenOf: DropPeer?
    private var outgoing: Outgoing?
    /// Looks for the nearest device until the person picks one.
    private var seeking: Task<Void, Never>?

    private struct Outgoing {
        let file: URL
        /// Nobody yet, while the nearest device is still looked for.
        var key: Data?
        var picture: DropPicture?
        var sender: DropSender?
        /// Tells the events of one connection from those of the next.
        var attempt = 0
        var connected = false
        var retry: Task<Void, Never>?
    }

    public init(core: Core, folder: URL, platformWord: String, deliver: @escaping @MainActor ([URL]) async -> String) {
        self.core = core
        self.folder = folder
        self.platformWord = platformWord
        self.deliver = deliver
        receives = !UserDefaults.standard.bool(forKey: Self.offKey)
        _ = DropShader.shared
    }

    // MARK: Being found and finding

    public func start() {
        guard !running else { return }
        running = true
        network.onChange = { [weak self] in self?.found($0) }
        network.search()
        listen()
    }

    /// A phone calls this when it leaves the screen: the system stops it anyway.
    public func stop() {
        guard running else { return }
        running = false
        powerUpdates?.cancel()
        readings.removeAll()
        lowPower.removeAll()
        #if os(iOS)
        UIDevice.current.isBatteryMonitoringEnabled = false
        #endif
        midnight?.cancel()
        network.publish(nil, port: 0)
        radio.stop()
        network.stopSearch()
        network.onChange = nil
        receiver?.stop()
        receiver = nil
        leave()
    }

    private func listen() {
        do {
            let ears = Ears { [weak self] id, event in self?.heard(id, event) } stopped: { [weak self] in
                guard let self, running else { return }
                receiver = nil
                listen()
            }
            receiver = try core.startDropReceiver(folder: folder.path, listener: ears)
            advertise()
        } catch {
            logger.error("cannot receive: \(error.localizedDescription, privacy: .public)")
        }
    }

    private func advertise() {
        guard running, let receiver else { return }
        powerUpdates?.cancel()
        #if os(iOS)
        if !receives { UIDevice.current.isBatteryMonitoringEnabled = false }
        #endif
        if receives {
            receiver.setBattery(value: LocalPower.sample())
            powerUpdates = Task { [weak receiver] in
                while !Task.isCancelled {
                    do { try await Task.sleep(for: .seconds(60)) } catch { return }
                    receiver?.setBattery(value: LocalPower.sample())
                }
            }
        }
        receiver.setReceiving(receiving: receives ? .known : .off)
        #if os(macOS)
        // After setReceiving: the clipboard can't become active while it is off.
        onClipboardReceiver?(receiver, receives)
        #endif
        let advertisement = receiver.advertisement(platformWord: platformWord)
        ownID = advertisement.flatMap { readDropAdvertisement(txt: $0.txt)?.rid }
        network.publish(advertisement, port: receiver.port())
        beNoticed()
        // The id changes at midnight UTC.
        midnight?.cancel()
        let left = 86_400 - Date().timeIntervalSince1970.truncatingRemainder(dividingBy: 86_400) + 1
        midnight = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(left * 1_000_000_000))
            if !Task.isCancelled { self?.advertise() }
        }
    }

    private func found(_ spots: [DropSpot]) {
        self.spots = spots
        resolving?.cancel()
        resolving = Task { [weak self] in await self?.resolve(spots) }
    }

    /// Names the devices behind the changing ids.
    private func resolve(_ spots: [DropSpot]) async {
        var devices: [Data: DropDevice] = [:]
        var again = false
        for spot in spots where spot.sighting.rid != ownID {
            let core = core
            let found = await Task.detached(priority: .userInitiated) {
                try? core.identifyDropDevice(rid: spot.sighting.rid, host: spot.host, port: spot.port)
            }.value
            if Task.isCancelled { return }
            again = again || found?.again == true
            guard let device = found?.device else { continue }
            devices[device.publicKey] = DropDevice(key: device.publicKey, name: device.displayName, platform: device.platform,
                                                   isMine: device.kind == .personal, host: spot.host, port: spot.port)
        }
        let personal = Set((try? core.myDevices())?.map(\.publicKey) ?? [])
        lowPower = lowPower.filter { devices[$0.key]?.isMine == true }
        readings = readings.filter { personal.contains($0.key) }
        ready = devices.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        #if os(macOS)
        updateClipboardPeers()
        #endif
        if let outgoing, !outgoing.connected { connect() }
        guard again else { return }
        try? await Task.sleep(nanoseconds: 3_000_000_000)
        if !Task.isCancelled { await resolve(spots) }
    }

    /// The person added, renamed or removed a device.
    public func refresh() {
        found(spots)
    }

    /// Lets My Devices tell how near this one is. `asking` may show the system's
    /// question; it's only worth it for someone with devices to tell apart.
    private func beNoticed(asking: Bool = false) {
        guard running, receives else { return radio.stop() }
        guard DropRadio.isAllowed || (asking && DropRadio.isUndecided && hasSeveralDevices) else { return }
        let core = core
        radio.broadcast { core.dropBeacon() }
    }

    private var hasSeveralDevices: Bool {
        ((try? core.trustedDevices()) ?? []).filter { $0.kind == .personal }.count > 1
    }

    // MARK: Sending

    /// Opens the moment with this photo at the bottom of the gap. Without a
    /// device, it is for the nearest one.
    public func send(_ file: URL, to device: DropDevice?) {
        guard moment == nil || closing != nil else { return }
        drop()
        beNoticed(asking: true)
        outgoing = Outgoing(file: file, key: device?.key)
        let moment = open(.sender, peer: device?.name ?? "")
        moment.onCue = { [weak self] in self?.sending($0) }
        moment.onMotion = { [weak self] in self?.outgoing?.sender?.moved(movement: $0) }
        if let device { moment.title = say("Looking for %@…", device.name) } else { seekNearest() }
        Task { [weak self] in
            let picture = await Task.detached(priority: .userInitiated) { DropPicture(file: file) }.value
            guard let self, self.moment === moment else { return }
            guard let picture else { return self.stopped(.badFiles) }
            self.outgoing?.picture = picture
            moment.show(photo: picture.image)
            self.connect()
        }
    }

    /// Follows the nearest device until the person takes the photo or picks one.
    private func seekNearest() {
        let near = core.dropNearness()
        if DropRadio.isAllowed || (DropRadio.isUndecided && hasSeveralDevices) {
            radio.listen { near.heard(uuid: $0, dbm: Int16(clamping: $1)) }
        }
        let began = Date()
        seeking = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, let moment, !moment.isOver else { return }
                let ready = nearby
                logger.debug("near: \(ready.map { near.level(key: $0.key).map(String.init) ?? "-" }.joined(separator: " "), privacy: .public) dBm")
                if let key = near.nearest(ready: ready.map(\.key)), let device = ready.first(where: { $0.key == key }) {
                    pick(device)
                } else if outgoing?.key == nil, Date().timeIntervalSince(began) > 1.5 {
                    // The network has had time to show them all.
                    if ready.count == 1 { pick(ready[0]) }
                    else if ready.isEmpty { tell(say("Open Oyna on your other device"), say("The photo is ready as soon as it's there.")) }
                    else if radio.hears { tell(say("Bring your devices close together"), say("Or choose one below.")) }
                    else { tell(say("Choose a device"), "") }
                } else if outgoing?.key == nil, moment.title.isEmpty {
                    moment.title = say("Looking for your devices…")
                }
                try? await Task.sleep(nanoseconds: 200_000_000)
            }
        }
    }

    private func stopSeeking() {
        seeking?.cancel()
        seeking = nil
        radio.stopListening()
    }

    /// The person's own choice: from now on being near changes nothing.
    func choose(_ device: DropDevice) {
        stopSeeking()
        pick(device)
    }

    private func pick(_ device: DropDevice) {
        guard outgoing != nil, outgoing?.key != device.key, moment?.phase == .apart || moment?.phase == .together else { return }
        disconnect()
        outgoing?.key = device.key
        moment?.peer = device.name
        moment?.title = say("Looking for %@…", device.name)
        moment?.detail = ""
        moment?.change { $0.setNear(near: false) }
        connect()
    }

    private func disconnect() {
        outgoing?.retry?.cancel()
        outgoing?.sender?.cancel()
        outgoing?.sender = nil
        outgoing?.connected = false
        outgoing?.attempt += 1
    }

    private func connect() {
        guard var next = outgoing, next.sender == nil, next.picture != nil, moment?.isOver == false else { return }
        guard let key = next.key else { return }
        guard let device = nearby.first(where: { $0.key == key }) else { return waitForIt() }
        next.attempt += 1
        let attempt = next.attempt
        let ears = SendEars { [weak self] event in
            guard let self, self.outgoing?.attempt == attempt else { return }
            self.heard(event)
        }
        next.sender = try? core.startDrop(host: device.host, port: device.port, publicKey: device.key, listener: ears)
        outgoing = next
        if next.sender == nil { waitForIt() }
    }

    /// The other device is not there, or its Oyna is closed.
    private func waitForIt() {
        guard let moment, !moment.isOver else { return }
        outgoing?.retry?.cancel()
        outgoing?.retry = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled, let self, self.outgoing?.connected == false else { return }
            self.tell(say("Open Oyna on %@", moment.peer), say("The photo is ready as soon as it's there."))
            self.connect()
        }
    }

    private func sending(_ cue: DropCue) {
        guard let outgoing, let moment else { return }
        switch cue {
        case .meet:
            tell(say("Push it up to send"), say("To %@", moment.peer))
        case .send:
            stopSeeking()
            tell(say("Sending…"), "")
            do {
                guard let sender = outgoing.sender else { return stopped(.unreachable) }
                try sender.send(files: [DropFile(name: outgoing.file.lastPathComponent, path: outgoing.file.path)])
            } catch { stopped(.badFiles) }
        case .saved:
            tell(say("Saved on %@", moment.peer), "")
            finish(after: 2.2)
        default: break
        }
    }

    private func heard(_ event: DropSendEvent) {
        guard let moment, let outgoing else { return }
        switch event {
        case .connected(let peer):
            self.outgoing?.connected = true
            outgoing.retry?.cancel()
            moment.peer = nearby.first { $0.key == peer.publicKey }?.name ?? peer.name
            outgoing.sender?.near(content: .photos, count: 1, grid: outgoing.picture?.grid)
            if let preview = outgoing.picture?.preview { outgoing.sender?.preview(jpeg: preview) }
            moment.change { $0.setNear(near: true) }
        case .accepted: break
        case .progress(let sent, let total):
            moment.share = Double(sent) / Double(max(total, 1))
        case .saved:
            moment.change { $0.saved() }
        case .failed(let reason):
            self.outgoing?.sender = nil
            self.outgoing?.connected = false
            stopped(reason)
        }
    }

    private func stopped(_ reason: DropFailure) {
        guard let moment else { return }
        let sent = moment.phase == .flying || moment.phase == .landed
        moment.change { $0.failed() }
        switch reason {
        case .unreachable, .stopped, .cancelled:
            if sent { tell(say("It didn't arrive"), say("Trying to reach %@ again…", moment.peer)) }
            waitForIt()
            return
        case .badFiles: tell(say("That photo can't be sent"), "")
        case .declined: tell(say("%@ said no", moment.peer), "")
        case .notAllowed: tell(say("%@ doesn't take files from this device", moment.peer), "")
        case .busy: tell(say("%@ is busy with another file", moment.peer), say("Try again in a moment."))
        case .tooLarge: tell(say("That's too large for %@", moment.peer), "")
        case .noSpace: tell(say("%@ is out of space", moment.peer), "")
        }
        moment.isOver = true
    }

    // MARK: Showing this device's screen

    /// Asks `device` to open this one's screen, which is already served on
    /// `port`. Nil means the person there said yes. Cancel the task to stop asking.
    public func showScreen(on device: DropDevice, port: UInt16) async -> DropFailure? {
        let (answers, told) = AsyncStream.makeStream(of: DropFailure?.self)
        let ears = SendEars { event in
            switch event {
            case .saved: told.yield(nil)
            case .failed(let reason): told.yield(reason)
            default: break
            }
        }
        guard let sender = try? core.startDrop(host: device.host, port: device.port, publicKey: device.key, listener: ears) else {
            return .unreachable
        }
        sender.show(port: port)
        return await withTaskCancellationHandler {
            for await answer in answers { return answer }
            return .cancelled
        } onCancel: { sender.cancel() }
    }

    // MARK: Receiving

    private func heard(_ id: UInt64, _ event: DropEvent) {
        if case .saved(let names) = event {
            // Also for one that came while something else was on the screen.
            saved(names, shown: incoming == id ? moment : nil)
            return
        }
        switch event {
        case .action(let peer, let code):
            handleAction(id, peer: peer, code: code)
        case .near(let peer, _, _, let grid):
            guard show(id, from: peer) else { return }
            if let image = grid.flatMap(DropPicture.image(fromGrid:)) { moment?.show(photo: image) }
            moment?.change { $0.setNear(near: true) }
        case .offer(let peer, let items, _, let ask):
            guard show(id, from: peer), let moment else { return }
            if ask {
                moment.asks = true
                window?.takesClicks(true)
                moment.change { $0.setNear(near: true) }
                tell(items.count == 1 ? say("%@ wants to send you a file", moment.peer)
                        : say("%1$@ wants to send you %2$lld files", moment.peer, Int64(items.count)),
                     items.contains(where: \.risky) ? say("It could run a program. Accept it only if you expect it.") : "")
            } else {
                moment.change { $0.offered() }
            }
        case .show(let peer):
            guard show(id, from: peer), let moment else {
                receiver?.answer(id: id, accept: false)
                return
            }
            screenOf = peer
            moment.asks = true
            window?.takesClicks(true)
            moment.change { $0.setNear(near: true) }
            tell(say("%@ wants to show you its screen", moment.peer), "")
        case .open(let host, let port):
            guard incoming == id, let peer = screenOf else { return }
            drop()
            openScreen?(host, port, peer)
        default:
            guard incoming == id, let moment else { return }
            follow(event, moment)
        }
    }

    private func follow(_ event: DropEvent, _ moment: DropMoment) {
        switch event {
        case .gone:
            moment.change { $0.setNear(near: false) }
            finish(after: 0.7)
        case .moved(let movement):
            moment.change { $0.peerMoved(movement: movement) }
        case .preview(let jpeg):
            if let image = DropPicture.load(jpeg, side: 640) { moment.show(photo: image) }
        case .progress(let received, let total):
            moment.share = Double(received) / Double(max(total, 1))
            moment.change { $0.setReceived(share: Float(received) / Float(max(total, 1))) }
        case .ended(let reason):
            moment.asks = false
            window?.takesClicks(false)
            let began = moment.phase == .flying || moment.phase == .landed
            moment.change { $0.failed() }
            let quiet = !began || reason == .senderCancelled || reason == .declined
            tell(quiet ? "" : say("It didn't arrive"), "")
            finish(after: quiet ? 0.7 : 2.2)
        default: break
        }
    }

    /// Whether this Drop is the one on the screen, opening it when there is room.
    private func show(_ id: UInt64, from peer: DropPeer) -> Bool {
        if incoming == id {
            closing?.cancel()
            closing = nil
            return true
        }
        guard moment == nil || closing != nil else { return false }
        drop()
        incoming = id
        let name = ready.first { $0.key == peer.publicKey }?.name ?? peer.name
        let moment = open(.receiver, peer: name)
        moment.title = say("From %@", name)
        return true
    }

    func answer(_ yes: Bool) {
        guard let incoming, let moment else { return }
        moment.asks = false
        window?.takesClicks(false)
        receiver?.answer(id: incoming, accept: yes)
        // A screen has nothing to catch: it opens as soon as Rust says so.
        if yes, screenOf == nil {
            tell(say("From %@", moment.peer), "")
            moment.change { $0.offered() }
        }
    }

    private func saved(_ names: [String], shown moment: DropMoment?) {
        let files = names.map { folder.appendingPathComponent($0) }
        Task { [weak self] in
            guard let self else { return }
            // Before it is moved away.
            let image = moment == nil ? nil : await Task.detached(priority: .userInitiated) {
                files.first.flatMap { DropPicture.load($0, side: 2048) }
            }.value
            if let image, self.moment === moment { moment?.show(photo: image) }
            let place = await self.deliver(files)
            self.beNoticed(asking: true)
            guard let moment, self.moment === moment else { return }
            moment.onCue = { [weak self] cue in
                guard cue == .saved else { return }
                self?.tell(place, say("From %@", moment.peer))
                self?.finish(after: 3)
            }
            moment.change { $0.saved() }
        }
    }

    // MARK: The moment

    private func open(_ side: DropSide, peer: String) -> DropMoment {
        let moment = DropMoment(side: side, peer: peer, calm: DropWindow.calm)
        self.moment = moment
        window = DropWindow(moment, center: self)
        return moment
    }

    private func tell(_ title: String, _ detail: String) {
        guard let moment, moment.title != title || moment.detail != detail else { return }
        moment.title = title
        moment.detail = detail
        if !title.isEmpty { DropWords.announce(detail.isEmpty ? title : "\(title). \(detail)") }
    }

    private func finish(after seconds: Double) {
        closing?.cancel()
        closing = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            if !Task.isCancelled { self?.drop() }
        }
    }

    /// The person closed the sending screen.
    public func leave() {
        if let incoming { receiver?.cancel(id: incoming) }
        drop()
    }

    private func drop() {
        closing?.cancel()
        closing = nil
        stopSeeking()
        disconnect()
        if let file = outgoing?.file, file.lastPathComponent.hasPrefix("Oyna-camera-"),
           file.deletingLastPathComponent().standardizedFileURL == FileManager.default.temporaryDirectory.standardizedFileURL {
            try? FileManager.default.removeItem(at: file)
        }
        outgoing = nil
        incoming = nil
        screenOf = nil
        moment?.end()
        moment = nil
        window?.close()
        window = nil
    }
}

/// Rust calls these on its own threads; the queue keeps the order.
private final class Ears: DropListener, @unchecked Sendable {
    private let heard: @MainActor (UInt64, DropEvent) -> Void
    private let stopped: @MainActor () -> Void

    init(heard: @escaping @MainActor (UInt64, DropEvent) -> Void, stopped: @escaping @MainActor () -> Void) {
        self.heard = heard
        self.stopped = stopped
    }

    func onDrop(id: UInt64, event: DropEvent) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.heard(id, event) } }
    }

    func onReceiverStopped() {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.stopped() } }
    }
}

private final class SendEars: DropSendListener, @unchecked Sendable {
    private let heard: @MainActor (DropSendEvent) -> Void

    init(heard: @escaping @MainActor (DropSendEvent) -> Void) { self.heard = heard }

    func onSend(event: DropSendEvent) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.heard(event) } }
    }
}
