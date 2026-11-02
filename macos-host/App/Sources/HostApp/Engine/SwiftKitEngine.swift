import Foundation
import OynaHostKit

/// Part A engine: today's Swift host, unchanged, driven in-process.
///
/// `StreamServer.run()` owns a blocking accept loop, so it gets its own
/// thread. The advertiser is started and stopped on the same thread as the
/// server to keep the mDNS lifecycle ordered.
public final class SwiftKitEngine: HostEngine, HostEvents {
    public var onChange: ((EngineStatus) -> Void)?
    public var onViewers: (([ViewerSession]) -> Void)?
    /// The Swift host has no file-drop receiver, so this never fires.
    public var onFilesReceived: ((String, UInt16, [String]) -> Void)?

    public private(set) var status: EngineStatus = .stopped {
        didSet {
            guard oldValue != status else { return }
            let status = self.status
            DispatchQueue.main.async { [weak self] in
                self?.onChange?(status)
            }
        }
    }

    public private(set) var viewers: [ViewerSession] = []

    public var isPaused: Bool {
        lock.lock()
        defer { lock.unlock() }
        return paused
    }

    private let lock = NSLock()
    private var thread: Thread?
    private var advertiser: HostAdvertiser?
    private var server: StreamServer?
    private var isRunning = false
    private var paused = false

    public init() {}

    public func start(_ configuration: EngineConfiguration) throws {
        lock.lock()
        defer { lock.unlock() }
        guard !isRunning else { return }

        let options = makeOptions(configuration)
        do {
            try FileManager.default.createDirectory(at: configuration.deviceDirectory,
                                                    withIntermediateDirectories: true)
        } catch {
            status = .failed("device directory: \(error.localizedDescription)")
            throw error
        }

        // The app answers pairing and consent with windows; nil would fall back
        // to the terminal prompts, which a menu-bar app cannot show.
        let server = StreamServer(options: options, prompter: AppPrompter.shared, events: self)
        // Plan 14 A: the advertisement is the neutral label from the sealed
        // advertising key, never `configuration.serviceName`.
        let advertiser = HostAdvertiser(port: configuration.port,
                                        deviceDirectory: configuration.deviceDirectory)
        self.server = server
        self.advertiser = advertiser
        isRunning = true
        paused = false
        status = .running(port: configuration.port)

        let thread = Thread { [weak self] in
            advertiser.start()
            do {
                try server.run()
            } catch {
                self?.fail("\(error)")
            }
            advertiser.stop()
        }
        thread.name = "oyna.host.server"
        thread.qualityOfService = .userInitiated
        self.thread = thread
        thread.start()
    }

    /// This Mac's public key while the host runs (plan 02).
    public var publicKey: Data? {
        lock.lock()
        defer { lock.unlock() }
        return server?.publicKey
    }

    /// This Mac's advertising key while the host runs (plan 02).
    public var advertisingKey: Data? {
        lock.lock()
        defer { lock.unlock() }
        return server?.advertisingKey
    }

    /// Trusts a locally installed sibling (the login-window helper).
    public func addLocalSibling(peerKey: Data, name: String) throws {
        lock.lock()
        let running = server
        lock.unlock()
        guard let running else { throw EngineError.notRunning }
        try running.addLocalSibling(peerKey: peerKey, name: name)
    }

    public func stop() {
        lock.lock()
        defer { lock.unlock() }
        guard isRunning else { return }
        isRunning = false
        server?.shutdown()
        advertiser?.stop()
        server = nil
        advertiser = nil
        thread = nil
        paused = false
        publish(viewers: [])
        status = .stopped
    }

    public func setPaused(_ paused: Bool) {
        lock.lock()
        let server = self.server
        self.paused = paused && server != nil
        lock.unlock()
        server?.setPaused(paused)
    }

    public func openPairingOffer() throws -> Date {
        lock.lock()
        let server = self.server
        lock.unlock()
        guard let server else { throw EngineError.notRunning }
        return try server.openPairingOffer()
    }

    public enum EngineError: Error, CustomStringConvertible {
        case notRunning

        public var description: String {
            switch self {
            case .notRunning: return "the host is not running"
            }
        }
    }

    // MARK: - HostEvents

    public func sessionStarted(peer: String, canControl: Bool) {
        lock.lock()
        var next = viewers.filter { $0.peer != peer }
        next.append(ViewerSession(peer: peer, canControl: canControl))
        lock.unlock()
        publish(viewers: next)
    }

    public func sessionEnded(peer: String) {
        lock.lock()
        let next = viewers.filter { $0.peer != peer }
        lock.unlock()
        publish(viewers: next)
    }

    private func publish(viewers next: [ViewerSession]) {
        lock.lock()
        guard viewers != next else {
            lock.unlock()
            return
        }
        viewers = next
        lock.unlock()
        DispatchQueue.main.async { [weak self] in
            self?.onViewers?(next)
        }
    }

    private func fail(_ reason: String) {
        lock.lock()
        isRunning = false
        lock.unlock()
        status = .failed(reason)
    }

    /// Mirrors the flags `main.swift` builds for `--device-dir --require-consent`.
    private func makeOptions(_ configuration: EngineConfiguration) -> HostOptions {
        var options = HostOptions()
        options.port = configuration.port
        options.deviceDir = configuration.deviceDirectory.path
        options.maxViewers = configuration.maxViewers
        options.requireConsent = configuration.requireConsent
        options.serviceName = configuration.serviceName
        return options
    }
}
