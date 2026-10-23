import Foundation
import Network
import OrchardStreamCore

/// One actor owns packet parsing and ordered writes. Network's callback queue is
/// only the required NWConnection adapter; callbacks never mutate actor state.
actor HostTransport {
    private let connection: NWConnection
    private var sequence: UInt32 = 0
    private var timedOut = false
    private let paired: Bool
    private let pairingToken: Data?

    init(settings: ConnectionSettings) throws {
        guard settings.isValid, let port = NWEndpoint.Port(rawValue: UInt16(settings.port)) else {
            throw ClientError.message("Enter a host and a port from 1 to 65535.")
        }
        self.paired = settings.paired
        let parameters: NWParameters
        if settings.paired {
            guard let key = PairingStore.load(id: settings.id), key.count == 64 else { throw ClientError.pairing }
            parameters = TLSParameters.paired(key: key)
            pairingToken = Data(key.suffix(32))
        } else {
            let tcp = NWProtocolTCP.Options()
            tcp.noDelay = true
            parameters = NWParameters(tls: nil, tcp: tcp)
            pairingToken = nil
        }
        if let name = settings.serviceName {
            connection = NWConnection(to: .service(name: name, type: "_orchardpane._tcp", domain: settings.serviceDomain ?? "local.", interface: nil), using: parameters)
        } else {
            connection = NWConnection(host: NWEndpoint.Host(settings.host.trimmingCharacters(in: .whitespacesAndNewlines)), port: port, using: parameters)
        }
    }

    func open() async throws {
        let timer = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(8)); await self?.expire() }
            catch { return }
        }
        defer { timer.cancel() }
        let (states, continuation) = AsyncThrowingStream<Void, Error>.makeStream()
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready: continuation.yield(()); continuation.finish()
            case .failed(let error):
                if case .tls = error { continuation.finish(throwing: ClientError.authentication) }
                else { continuation.finish(throwing: error) }
            case .waiting: break // Allow a transient path change until the timeout.
            case .cancelled: continuation.finish(throwing: CancellationError())
            default: break
            }
        }
        connection.start(queue: DispatchQueue(label: "dev.orchardpane.ios.tcp"))
        for try await _ in states {
            if let pairingToken {
                do {
                    try await sendRaw(Data("OPA1".utf8) + pairingToken)
                    let reply = try await receive(minimum: 5, maximum: 5)
                    guard reply == Data([0x4f, 0x50, 0x41, 0x31, 1]) else { throw ClientError.authentication }
                } catch { throw ClientError.authentication }
            }
            return
        }
        if timedOut { throw ClientError.timeout }
        throw CancellationError()
    }

    func receive(minimum: Int = 1, maximum: Int = 256 * 1024) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            connection.receive(minimumIncompleteLength: minimum, maximumLength: maximum) { data, _, complete, error in
                if let error { continuation.resume(throwing: error) }
                else if let data, !data.isEmpty { continuation.resume(returning: data) }
                else if complete { continuation.resume(throwing: ClientError.message("The host closed the stream.")) }
                else { continuation.resume(throwing: ClientError.message("The host returned an empty read.")) }
            }
        }
    }

    func send(_ packets: [OPV1Packet]) async throws {
        var data = Data()
        for packet in packets {
            data.append(OPV1Packet(kind: packet.kind, flags: packet.flags,
                                   sequence: sequence, payload: packet.payload).encoded)
            sequence &+= 1
        }
        try await sendRaw(data)
    }

    private func sendRaw(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            connection.send(content: data, completion: .contentProcessed { error in
                if let error { continuation.resume(throwing: error) }
                else { continuation.resume() }
            })
        }
    }

    func close() { connection.cancel() }
    func expire() { timedOut = true; connection.cancel() }
}
