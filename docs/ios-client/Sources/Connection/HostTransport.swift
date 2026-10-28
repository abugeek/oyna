import Foundation
import Network
import OrchardStreamCore

/// One actor owns packet parsing and ordered writes. Network's callback queue is
/// only the required NWConnection adapter; callbacks never mutate actor state.
actor HostTransport {
    /// How this connection authenticates the host.
    enum Credential: Sendable {
        /// A stored pairing: certificate pin + token, authenticated with OPA1.
        case stored(Data)
        /// A 6-digit PIN. `allowLegacy` is explicit user consent to the old
        /// OPA1 PIN handshake; without it only OPA2 runs and a v1-only host is
        /// reported as `.legacyPairingRequired`.
        case pin(String, allowLegacy: Bool)
    }

    private let connection: NWConnection
    private var sequence: UInt32 = 0
    private var timedOut = false
    private let credential: Credential?
    /// Leaf-certificate hash the TLS session saw, filled in by the verify block.
    private let binding: TLSParameters.CertificateBinding?
    /// `fingerprint ‖ token` after a successful OPA2 enrolment.
    private var enrolled: Data?

    init(settings: ConnectionSettings, credential: Credential?) throws {
        guard settings.isValid, let port = NWEndpoint.Port(rawValue: UInt16(settings.port)) else {
            throw ClientError.message("Enter a host and a port from 1 to 65535.")
        }
        self.credential = credential
        let parameters: NWParameters
        switch credential {
        case .stored(let key):
            binding = nil
            parameters = TLSParameters.paired(key: key)
        case .pin:
            // PIN mode accepts any certificate: the PAKE authenticates the host
            // and the observed leaf becomes the pin.
            let observed = TLSParameters.CertificateBinding()
            binding = observed
            parameters = TLSParameters.pairingPIN(binding: observed)
        case nil:
            binding = nil
            let tcp = NWProtocolTCP.Options()
            tcp.noDelay = true
            parameters = NWParameters(tls: nil, tcp: tcp)
        }
        if let name = settings.serviceName {
            connection = NWConnection(
                to: .service(
                    name: name, type: "_orchardpane._tcp",
                    domain: settings.serviceDomain ?? "local.", interface: nil),
                using: parameters)
        } else {
            let host = NWEndpoint.Host(settings.host.trimmingCharacters(in: .whitespacesAndNewlines))
            connection = NWConnection(host: host, port: port, using: parameters)
        }
    }

    /// Runs TLS and the pairing handshake. A PIN credential uses OPA2; a stored
    /// credential keeps using the OPA1 token on a pinned connection.
    func open() async throws {
        let timer = Task { [weak self] in
            do {
                try await Task.sleep(for: .seconds(15))
                await self?.expire()
            } catch { return }
        }
        defer { timer.cancel() }
        let (states, continuation) = AsyncThrowingStream<Void, Error>.makeStream()
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready:
                continuation.yield(())
                continuation.finish()
            case .failed(let error):
                if case .tls = error {
                    continuation.finish(throwing: ClientError.authentication)
                } else {
                    continuation.finish(throwing: error)
                }
            case .waiting: break  // Allow a transient path change until the timeout.
            case .cancelled: continuation.finish(throwing: CancellationError())
            default: break
            }
        }
        connection.start(queue: DispatchQueue(label: "dev.orchardpane.ios.tcp"))
        for try await _ in states {
            try await authenticate()
            return
        }
        if timedOut { throw ClientError.timeout }
        throw CancellationError()
    }

    /// `fingerprint ‖ token` once an OPA2 enrolment succeeded, else nil.
    func enrolledPairing() -> Data? { enrolled }

    private func authenticate() async throws {
        let stream = NWConnectionPairingStream(
            connection: connection, queue: DispatchQueue(label: "dev.orchardpane.ios.pairing"), timeout: 15)
        switch credential {
        case nil:
            return
        case .stored(let key) where key.count == 64:
            // OPA1 on the pinned connection, exactly as before.
            do {
                try await sendRaw(Data("OPA1".utf8) + key.suffix(32))
                let reply = try await receive(minimum: 5, maximum: 5)
                guard reply == Data([0x4f, 0x50, 0x41, 0x31, 1]) else { throw ClientError.authentication }
            } catch { throw ClientError.authentication }
        case .pin(let pin, let allowLegacy):
            guard let fingerprint = binding?.fingerprint else { throw ClientError.authentication }
            if allowLegacy {
                // Explicit consent: the deterministic OPA1 token for this PIN.
                guard let token = PairingCode.parse(pin)?.clientToken else { throw ClientError.pairing }
                do {
                    try await sendRaw(Data("OPA1".utf8) + token)
                    let reply = try await receive(minimum: 5, maximum: 5)
                    guard reply == Data([0x4f, 0x50, 0x41, 0x31, 1]) else { throw ClientError.authentication }
                } catch { throw ClientError.authentication }
                enrolled = fingerprint + token
                return
            }
            do {
                let token = try await PairingV2ClientHandshake.run(
                    stream: stream, pin: pin, clientId: PairingStore.clientId(), binding: fingerprint)
                enrolled = fingerprint + token.copyBytes()
            } catch PairingV2SessionError.legacyPairingRequired {
                // Never downgrade silently (design 2.8): the UI must ask.
                throw ClientError.legacyPairingRequired
            } catch {
                throw ClientError.authentication
            }
        case .stored:
            throw ClientError.pairing
        }
    }

    func receive(minimum: Int = 1, maximum: Int = 256 * 1024) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            connection.receive(minimumIncompleteLength: minimum, maximumLength: maximum) { data, _, complete, error in
                if let error {
                    continuation.resume(throwing: error)
                } else if let data, !data.isEmpty {
                    continuation.resume(returning: data)
                } else if complete {
                    continuation.resume(throwing: ClientError.message("The host closed the stream."))
                } else {
                    continuation.resume(throwing: ClientError.message("The host returned an empty read."))
                }
            }
        }
    }

    func send(_ packets: [OPV1Packet]) async throws {
        var data = Data()
        for packet in packets {
            data.append(
                OPV1Packet(
                    kind: packet.kind, flags: packet.flags,
                    sequence: sequence, payload: packet.payload
                ).encoded)
            sequence &+= 1
        }
        try await sendRaw(data)
    }

    private func sendRaw(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            connection.send(
                content: data,
                completion: .contentProcessed { error in
                    if let error { continuation.resume(throwing: error) } else { continuation.resume() }
                })
        }
    }

    func close() { connection.cancel() }
    func expire() {
        timedOut = true
        connection.cancel()
    }
}
