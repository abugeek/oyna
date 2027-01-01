import Foundation
import OynaHostFfi
import OynaHostKit
import OynaStreamCore

/// Part B engine (plan 09-M6): the Rust host behind the same `HostEngine`
/// protocol as `SwiftKitEngine`.
///
/// Prompts go to the app's existing windows through `AppPrompter`, so the
/// person sees the same comparison, consent and emblem as with the Swift host.
/// Rust publishes the Bonjour record and reports listener failures through
/// the same callback interface as viewer changes.
public final class RustEngine: HostEngine {
    public var onChange: ((EngineStatus) -> Void)?
    public var onViewers: (([ViewerSession]) -> Void)?
    public var onFilesReceived: ((String, UInt16, [String]) -> Void)?
    public var onFilesSent: ((Bool, String) -> Void)?

    public func sendFiles(_ urls: [URL]) throws -> String {
        do {
            return try control.sendFiles(paths: urls.map(\.path))
        } catch OynaHostFfi.HostError.SendBusy {
            throw SendFilesFailure.busy
        } catch {
            throw SendFilesFailure.noDevice
        }
    }

    public private(set) var status: EngineStatus = .stopped
    public private(set) var viewers: [ViewerSession] = []

    /// Set by the menu; capture and audio drop frames while true, so viewers
    /// keep the last picture and the encoder does no work.
    public private(set) var isPaused = false

    private let control = OynaHostFfi.HostEngine()
    private let prompts = RustPrompts()
    private weak var events: RustEvents?
    var hasActiveSession: Bool { events?.hasActiveSession == true }
    private var running = false
    /// True once the FFI host has finished starting (it starts off-main).
    private var started = false
    private var generation = 0

    /// This Mac's public key while the host runs (plan 02).
    public var publicKey: Data? { control.publicKey() }

    /// This Mac's advertising key while the host runs (plan 02; secret).
    public var advertisingKey: Data? { control.advertisingKey() }

    /// Trusts the login-window helper this Mac installed.
    public func addLocalSibling(peerKey: Data, name: String) throws {
        try control.addLocalSibling(peerKey: peerKey, name: name)
    }

    public init() {}

    public func start(_ configuration: EngineConfiguration) throws {
        guard !running else { return }
        do {
            try FileManager.default.createDirectory(at: configuration.deviceDirectory,
                                                    withIntermediateDirectories: true)
        } catch {
            status = .failed("device directory: \(error.localizedDescription)")
            throw error
        }

        let config = HostConfig(
            port: configuration.port,
            deviceDir: configuration.deviceDirectory.path,
            instanceName: configuration.serviceName,
            fps: 144,
            bitrateKbps: 20_000,
            monitor: 0,
            maxViewers: UInt32(configuration.maxViewers),
            requireConsent: configuration.requireConsent,
            viewOnly: false,
            opus: true,
            audioBitrateKbps: 192,
            audioRedundancy: 0,
            encodeQuality: false,
            logInput: false
        )

        // Developer rigs can avoid the login-Keychain prompt entirely
        // (`defaults write dev.oyna.hostapp oyna.fileKeystore -bool YES`).
        // The first start migrates the wrapping key out of the Keychain once.
        if UserDefaults.standard.bool(forKey: "oyna.fileKeystore") {
            setenv("OYNA_FILE_KEYSTORE", "1", 1)
        }

        // Opening the identity can touch the Keychain, which may show a prompt.
        // The main thread must stay free to run that prompt (and the menu bar),
        // so the FFI start runs off-main, like the Swift engine's server thread.
        running = true
        isPaused = false
        generation += 1
        let generation = generation
        let events = RustEvents(owner: self, generation: generation)
        self.events = events
        setStatus(.running(port: configuration.port))
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self else { return }
            do {
                try self.control.start(config: config, prompts: self.prompts, events: events)
            } catch {
                DispatchQueue.main.async {
                    guard generation == self.generation else { return }
                    self.running = false
                    self.setStatus(.failed("\(error)"))
                    log("rust engine: start failed: \(error)")
                }
                return
            }
            DispatchQueue.main.async {
                guard generation == self.generation else {
                    self.control.stop()
                    return
                }
                // A bind failure can arrive before this completion.
                guard self.running else { return }
                self.started = true
                // Lengths only: the advertising key is a secret.
                let publicBytes = self.control.publicKey()?.count ?? 0
                let advertisingBytes = self.control.advertisingKey()?.count ?? 0
                log("rust engine: started on port \(configuration.port) "
                    + "(identity \(publicBytes)B, advertising \(advertisingBytes)B)")
            }
        }
    }

    public func stop() {
        guard running else { return }
        running = false
        started = false
        generation += 1
        control.stop()
        events = nil
        isPaused = false
        setViewers([])
        setStatus(.stopped)
        log("rust engine: stopped")
    }

    public func setPaused(_ paused: Bool) {
        guard running else { return }
        control.setPaused(paused: paused)
        isPaused = paused
        log(paused ? "rust engine: paused" : "rust engine: resumed")
    }

    public func openPairingOffer() throws -> Date {
        guard running else { throw EngineError.notRunning }
        // `start()` returns before the FFI host is up; asking now would fail.
        guard started else { throw EngineError.starting }
        try control.openPairingOffer()
        return Date().addingTimeInterval(120)
    }

    /// The QR code for a scan offer, or `nil` when the host cannot make one.
    ///
    /// A host that cannot draw a code still pairs: the person compares the six
    /// digits instead.
    public func scanOfferQr() -> QrModules? {
        guard running, let code = try? control.scanOfferQr() else { return nil }
        return Self.modules(code)
    }

    /// Opens the scan offer the QR code stands for. Without an open offer the
    /// host has no secret to check a phone's proof against, so there is
    /// nothing to draw (`scanOfferQr()` alone always returned `nil`).
    public func openScanOffer() -> QrModules? {
        guard running, started else { return nil }
        do {
            return Self.modules(try control.openScanOffer())
        } catch {
            log("rust engine: scan offer failed: \(error)")
            return nil
        }
    }

    public func forgetDevice(publicKey: Data) throws -> Bool? {
        guard running, started else { return nil }
        do {
            return try control.forgetDevice(publicKey: publicKey)
        } catch OynaHostFfi.HostError.NotRunning {
            return nil
        }
    }

    public func editDevice(publicKey: Data, _ edit: TrustedDeviceStore.RunningEdit) throws -> Bool? {
        guard running, started else { return nil }
        do {
            switch edit {
            case .permissions(let bits):
                return try control.setDevicePermissions(publicKey: publicKey, bits: bits)
            case .askEachTime(let ask):
                return try control.setDeviceAskEachTime(publicKey: publicKey, ask: ask)
            case .nickname(let nickname):
                return try control.setDeviceNickname(publicKey: publicKey, nickname: nickname)
            }
        } catch OynaHostFfi.HostError.NotRunning {
            return nil
        }
    }

    public func closeScanOffer() {
        guard running, started else { return }
        control.closeScanOffer()
    }

    private static func modules(_ code: OynaHostFfi.QrCode) -> QrModules {
        QrModules(width: Int(code.width), modules: code.modules.map { $0 != 0 })
    }

    public enum EngineError: Error, CustomStringConvertible {
        case notRunning
        /// The host is still starting; try again in a moment.
        case starting

        public var description: String {
            switch self {
            case .notRunning: return "the host is not running"
            case .starting: return "the host is still starting"
            }
        }
    }

    // MARK: - Engine callbacks

    fileprivate func sessionStarted(peer: String, canControl: Bool) {
        var next = viewers.filter { $0.peer != peer }
        next.append(ViewerSession(peer: peer, canControl: canControl))
        setViewers(next)
    }

    fileprivate func sessionIdentified(peer: String, name: String?, kind: String, publicKey: Data?) {
        var next = viewers
        guard let index = next.firstIndex(where: { $0.peer == peer }) else { return }
        next[index].name = name
        next[index].kind = kind
        next[index].publicKey = publicKey
        next[index].identified = true
        setViewers(next)
    }

    fileprivate func sessionEnded(peer: String) {
        setViewers(viewers.filter { $0.peer != peer })
    }

    fileprivate func hostFailed(_ message: String, generation: Int) {
        guard running, generation == self.generation else { return }
        running = false
        started = false
        // Release the failed listener so the next start can retry.
        control.stop()
        events = nil
        isPaused = false
        setViewers([])
        setStatus(.failed(message))
        log("rust engine: listener failed: \(message)")
    }

    private func setStatus(_ next: EngineStatus) {
        guard status != next else { return }
        status = next
        DispatchQueue.main.async { [weak self] in
            self?.onChange?(next)
        }
    }

    private func setViewers(_ next: [ViewerSession]) {
        guard viewers != next else { return }
        viewers = next
        DispatchQueue.main.async { [weak self] in
            self?.onViewers?(next)
        }
    }
}

/// Bridges the Rust prompts to the app's existing windows.
private final class RustPrompts: HostPrompts, @unchecked Sendable {
    func confirmViewer(peer: String) -> PromptDecision {
        switch AppPrompter.shared.viewerRequest(peer: peer) {
        case .control: return .control
        case .watchOnly: return .viewOnly
        case .refuse: return .deny
        }
    }

    func askOneOff(peer: String) -> PromptDecision {
        // The one-off question is the same consent dialog today.
        confirmViewer(peer: peer)
    }

    func askRemember(peer: String) -> Bool {
        AppPrompter.shared.rememberRequest(peer: peer)
    }

    func confirmFiles(peer: String, files: [FilePromptInfo]) -> Bool {
        AppPrompter.shared.filesRequest(
            peer: peer,
            items: files.map { file in
                AppPrompter.FilePromptItem(
                    name: file.name,
                    size: file.size,
                    warning: file.warning)
            })
    }

    func pairRequest(peer: String,
                     digits: String,
                     emblemSeed: Data,
                     emblemShapes: Data,
                     emblemColors: Data) -> PairAnswer {
        let confirmation = CoreConfirmation(digits: digits,
                                            shapes: Array(emblemShapes),
                                            colors: Array(emblemColors))
        switch AppPrompter.shared.pairRequest(confirmation, peer: peer) {
        case .acceptSaved: return .acceptSaved
        case .acceptMine: return .acceptMine
        case .acceptOnce: return .acceptOnce
        default: return .reject
        }
    }
}

/// Forwards session events to the engine object on the main thread.
private final class RustEvents: OynaHostFfi.HostEvents, @unchecked Sendable {
    private weak var owner: RustEngine?

    private let generation: Int
    // Publish before returning to Rust, even if the main queue is busy.
    private let lock = NSLock()
    private var active = Set<String>()
    var hasActiveSession: Bool { lock.withLock { !active.isEmpty } }

    func sessionActivated(peer: String) {
        _ = lock.withLock { active.insert(peer) }
        DispatchQueue.main.async { UniversalClipboard.shared.refresh() }
    }

    init(owner: RustEngine, generation: Int) {
        self.owner = owner
        self.generation = generation
    }

    func hostFailed(message: String) {
        // The listener drops its callback as it exits, so capture the owner
        // directly and reject notifications from a previous run.
        DispatchQueue.main.async { [weak owner, generation] in
            owner?.hostFailed(message, generation: generation)
        }
    }

    func sessionStarted(peer: String, canControl: Bool) {
        DispatchQueue.main.async { [weak self] in
            self?.owner?.sessionStarted(peer: peer, canControl: canControl)
        }
    }

    func sessionIdentified(peer: String, name: String?, kind: ViewerKind, publicKey: Data?) {
        let word: String
        switch kind {
        case .mine: word = "mine"
        case .saved: word = "saved"
        case .once: word = "once"
        case .guest: word = "guest"
        }
        DispatchQueue.main.async { [weak self] in
            self?.owner?.sessionIdentified(peer: peer, name: name, kind: word, publicKey: publicKey)
        }
    }

    func sessionEnded(peer: String) {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            // Let the queued activation pause even a very short session.
            _ = self.lock.withLock { self.active.remove(peer) }
            self.owner?.sessionEnded(peer: peer)
        }
    }

    func filesReceived(peer: String, saved: UInt16, names: [String]) {
        DispatchQueue.main.async { [weak self] in
            guard let owner = self?.owner else { return }
            log("rust engine: received \(saved) file(s) from \(peer)")
            owner.onFilesReceived?(peer, saved, names)
        }
    }

    func filesSent(peer: String, result: SentFiles) {
        DispatchQueue.main.async { [weak self] in
            guard let owner = self?.owner else { return }
            log("rust engine: file transfer to \(peer) ended (delivered: \(result.delivered))")
            owner.onFilesSent?(result.delivered, result.message)
        }
    }

    func permissionProblem(message: String) {
        log("rust engine: permission problem: \(message)")
    }
}
