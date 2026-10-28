import Darwin
import Foundation
import Network
import OrchardStreamCore

/// Bridges one authenticated TLS client to the plaintext loopback session.
///
/// Pairing (OPA2 or the legacy OPA1 token) runs over the TLS connection; only then
/// is the backend connection opened. The backend gets an `OPI2` preamble with the
/// real client IPv4 address and the accepted 32-byte token, which the session uses
/// as its OPV2 sealing key.
final class PairedBridge {
    private let client: NWConnection
    private let backend: NWConnection
    private let state: PairingHostState
    private let binding: Data
    private let queue: DispatchQueue
    private let onClose: () -> Void
    private var stopped = false

    init(
        client: NWConnection, port: NWEndpoint.Port, state: PairingHostState, binding: Data,
        queue: DispatchQueue, onClose: @escaping () -> Void
    ) {
        self.client = client
        self.state = state
        self.binding = binding
        self.backend = NWConnection(host: "127.0.0.1", port: port, using: .tcp)
        self.queue = queue
        self.onClose = onClose
    }

    func start() {
        client.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            switch state {
            case .ready:
                Task { [weak self] in await self?.authenticate() }
            case .failed(let error):
                log("paired handshake failed: \(error)")
                self.stop()
            case .cancelled: self.stop()
            default: break
            }
        }
        client.start(queue: queue)
        queue.asyncAfter(deadline: .now() + 20) { [weak self] in
            guard let self else { return }
            if self.backend.state != .ready { self.stop() }
        }
    }

    private func authenticate() async {
        let stream = NWConnectionPairingStream(connection: client, queue: queue, timeout: 10)
        do {
            let session = try await state.accept(stream: stream, binding: binding)
            // No PIN, token or PAKE value in this line (design 2.11).
            log("paired client authenticated (\(session.protocolVersion.rawValue))")
            openBackend(token: session.token)
        } catch {
            log("paired client authentication rejected: \(error)")
            stop()
        }
    }

    private func openBackend(token: PairingToken) {
        let peer = clientIPv4()
        guard let peer, let bytes = ipv4Bytes(peer) else {
            log("paired client has no IPv4 peer; using backend address")
            startBackend()
            return
        }
        var preamble = Data("OPI2".utf8)
        preamble.append(bytes)
        preamble.append(token.copyBytes())
        log("paired client UDP peer \(peer)")
        backend.send(
            content: preamble,
            completion: .contentProcessed { [weak self] error in
                guard let self, !self.stopped, error == nil else {
                    self?.stop()
                    return
                }
                self.startBackend()
            })
    }

    private func startBackend() {
        backend.stateUpdateHandler = { [weak self] backendState in
            guard let self else { return }
            if case .ready = backendState {
                self.startForwarding()
            } else if case .failed = backendState {
                self.stop()
            }
        }
        backend.start(queue: queue)
    }

    private func startForwarding() {
        forward(client, to: backend)
        forward(backend, to: client)
    }

    private func clientIPv4() -> String? {
        let endpoint = client.currentPath?.remoteEndpoint ?? client.endpoint
        guard case .hostPort(let host, _) = endpoint else { return nil }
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
            guard error == nil, let data, !data.isEmpty else {
                self.stop()
                return
            }
            target.send(
                content: data,
                completion: .contentProcessed { [weak self] sendError in
                    guard let self, !self.stopped else { return }
                    if sendError != nil || done { self.stop() } else { self.forward(source, to: target) }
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
