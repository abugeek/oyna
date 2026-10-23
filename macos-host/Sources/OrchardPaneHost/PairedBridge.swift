import Foundation
import Network
import Darwin
import OrchardStreamCore

final class PairedBridge {
    private let client: NWConnection
    private let backend: NWConnection
    private let token: Data
    private let queue: DispatchQueue
    private let onClose: () -> Void
    private var stopped = false

    init(client: NWConnection, port: NWEndpoint.Port, token: Data, queue: DispatchQueue, onClose: @escaping () -> Void) {
        self.token = token
        self.client = client
        self.backend = NWConnection(host: "127.0.0.1", port: port, using: .tcp)
        self.queue = queue
        self.onClose = onClose
    }

    func start() {
        client.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            switch state {
            case .ready:
                self.authenticate()

            case .failed(let error): log("paired handshake failed: \(error)"); self.stop()
            case .cancelled: self.stop()
            default: break
            }
        }
        client.start(queue: queue)
        queue.asyncAfter(deadline: .now() + 10) { [weak self] in
            guard let self else { return }
            if self.backend.state != .ready { self.stop() }
        }
    }

    private func authenticate() {
        client.receive(minimumIncompleteLength: 36, maximumLength: 36) { [weak self] data, _, _, error in
            guard let self, let data, data.count == 36, error == nil,
                  data.prefix(4) == Data("OPA1".utf8),
                  TLSParameters.constantTimeEqual(Data(data.suffix(32)), self.token) else {
                log("paired client authentication rejected")
                self?.stop(); return
            }
            self.client.send(content: Data([0x4f, 0x50, 0x41, 0x31, 1]), completion: .contentProcessed { [weak self] error in
                guard let self, error == nil else { self?.stop(); return }
                log("paired client authenticated")
                self.backend.stateUpdateHandler = { [weak self] backendState in
                    guard let self else { return }
                    if case .ready = backendState {
                        self.startForwarding()
                    } else if case .failed = backendState { self.stop() }
                }
                self.backend.start(queue: self.queue)
            })
        }
    }

    private func startForwarding() {
        let peer = clientIPv4()
        if let peer, let bytes = ipv4Bytes(peer) {
            var preamble = Data("OPIP".utf8)
            preamble.append(bytes)
            log("paired client UDP peer \(peer)")
            backend.send(content: preamble, completion: .contentProcessed { [weak self] error in
                guard let self, !self.stopped, error == nil else { self?.stop(); return }
                self.forward(self.client, to: self.backend)
                self.forward(self.backend, to: self.client)
            })
        } else {
            log("paired client has no IPv4 peer; using backend address")
            forward(client, to: backend)
            forward(backend, to: client)
        }
    }

    private func clientIPv4() -> String? {
        let endpoint = client.currentPath?.remoteEndpoint ?? client.endpoint
        guard case let .hostPort(host, _) = endpoint else { return nil }
        switch host {
        case .ipv4(let address):
            return "\(address)"
        case .ipv6(let address):
            let text = "\(address)"
            // Network.framework represents IPv4-mapped addresses in this form.
            if text.hasPrefix("::ffff:") { return String(text.dropFirst(7)) }
            return nil
        case .name(let name, _):
            return name
        @unknown default:
            return nil
        }
    }

    private func ipv4Bytes(_ text: String) -> Data? {
        var address = in_addr()
        guard inet_pton(AF_INET, text, &address) == 1 else { return nil }
        return withUnsafeBytes(of: &address) { Data($0) }
    }

    private func forward(_ source: NWConnection, to target: NWConnection) {
        source.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { [weak self] data, _, done, error in
            guard let self, !self.stopped else { return }
            guard error == nil, let data, !data.isEmpty else { self.stop(); return }
            target.send(content: data, completion: .contentProcessed { [weak self] sendError in
                guard let self, !self.stopped else { return }
                if sendError != nil || done { self.stop() }
                else { self.forward(source, to: target) }
            })
        }
    }

    private func stop() {
        guard !stopped else { return }
        stopped = true
        client.cancel()
        backend.cancel()
        onClose()
    }
}
