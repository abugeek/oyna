import Foundation
import Network
import Security
import OynaStreamCore

/// TLS terminates before any OYN1 bytes reach the existing session parser.
/// The plaintext backend listens only on an ephemeral loopback port.
final class PairedListener {
    private let listener: NWListener
    private let token: Data
    private let backendPort: NWEndpoint.Port
    private let queue = DispatchQueue(label: "oyna.paired.listener")
    private var bridges: [UUID: PairedBridge] = [:]

    init(port: UInt16, backendPort: UInt16, keyFile: String? = nil) throws {
        guard let listenPort = NWEndpoint.Port(rawValue: port),
              let backend = NWEndpoint.Port(rawValue: backendPort) else { throw HostError.network("invalid TLS port") }
        let pairing = try PairingIdentity(keyFile: keyFile ?? "oyna.key")
        self.token = Data(pairing.credential.suffix(32))
        self.backendPort = backend
        listener = try NWListener(using: TLSParameters.server(identity: pairing.identity), on: listenPort)
    }

    func start() {
        listener.newConnectionHandler = { [weak self] connection in
            guard let self, self.bridges.count < 8 else { connection.cancel(); return }
            let id = UUID()
            let bridge = PairedBridge(client: connection, port: self.backendPort, token: self.token, queue: self.queue) { [weak self] in
                self?.bridges.removeValue(forKey: id)
            }
            self.bridges[id] = bridge
            bridge.start()
        }
        listener.stateUpdateHandler = { state in
            if case .failed(let error) = state { log("paired listener failed: \(error)") }
            if case .ready = state { log("paired listener ready") }
        }
        listener.start(queue: queue)
    }

    /// Cancels the listener and every bridged connection. The app calls this
    /// for Stop; the CLI never does, so behaviour there is unchanged.
    func stop() {
        listener.cancel()
        for bridge in bridges.values { bridge.stop() }
        bridges.removeAll()
    }
}
