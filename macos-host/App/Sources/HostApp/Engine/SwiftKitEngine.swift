import Foundation
import OynaHostKit

/// Part A engine: today's Swift host, unchanged, driven in-process.
///
/// `StreamServer.run()` owns a blocking accept loop, so it gets its own
/// thread. The advertiser is started and stopped on the same thread as the
/// server to keep the mDNS lifecycle ordered.
public final class SwiftKitEngine: HostEngine {
    public var onChange: ((EngineStatus) -> Void)?
    public private(set) var status: EngineStatus = .stopped {
        didSet {
            guard oldValue != status else { return }
            let status = self.status
            DispatchQueue.main.async { [weak self] in
                self?.onChange?(status)
            }
        }
    }

    private let lock = NSLock()
    private var thread: Thread?
    private var advertiser: HostAdvertiser?
    private var server: StreamServer?
    private var isRunning = false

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

        let server = StreamServer(options: options)
        let advertiser = HostAdvertiser(port: configuration.port,
                                        paired: true,
                                        name: configuration.serviceName)
        self.server = server
        self.advertiser = advertiser
        isRunning = true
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
        status = .stopped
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
