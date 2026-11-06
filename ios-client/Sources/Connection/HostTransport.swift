import Foundation
import Network
import OynaStreamCore

/// One actor owns packet parsing and ordered writes. Network's callback queue is
/// only the required NWConnection adapter; callbacks never mutate actor state.
///
/// A paired connection runs the core's mutual TLS over the raw TCP stream so
/// the app can get the TLS exporter media keys. A long code runs the pinned
/// TLS handshake. There is no plaintext path: a host that offers neither is
/// refused before the TCP connection is opened (plan 13 SEC1).
actor HostTransport {
    private let connection: NWConnection
    private var sequence: UInt32 = 0
    private var timedOut = false
    private let paired: Bool
    private let legacyCode: String?
    private var link: AsyncCoreTls?

    init(settings: ConnectionSettings, legacyCode: String? = nil) throws {
        guard settings.isValid, let port = NWEndpoint.Port(rawValue: UInt16(settings.port)) else {
            throw ClientError.message("Enter a host and a port from 1 to 65535.")
        }
        self.paired = settings.paired
        self.legacyCode = legacyCode
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        let parameters = NWParameters(tls: nil, tcp: tcp)
        if let name = settings.serviceName {
            connection = NWConnection(to: .service(name: name, type: "_oyna._tcp", domain: settings.serviceDomain ?? "local.", interface: nil), using: parameters)
        } else {
            connection = NWConnection(host: NWEndpoint.Host(settings.host.trimmingCharacters(in: .whitespacesAndNewlines)), port: port, using: parameters)
        }
    }

    func open() async throws {
        let transport: ViewerTransport
        do {
            transport = try ViewerSecurity.transport(
                paired: paired,
                hasLegacyCode: !(legacyCode ?? "").isEmpty
            )
        } catch {
            DebugLog.write("transport refused: no authenticated path")
            throw ClientError.insecureHost
        }
        DebugLog.write("transport open \(transport == .pinnedTLS ? "pinned" : "device")")
        try await waitReady()
        do {
            switch transport {
            case .pinnedTLS:
                guard let legacyCode, !legacyCode.isEmpty else {
                    throw ClientError.insecureHost
                }
                link = try await AsyncCoreTls.connectLegacy(
                    code: legacyCode,
                    core: CoreDevice.shared,
                    readRecord: { [weak self] in
                        guard let self else { throw CancellationError() }
                        return try await self.receiveRecord()
                    },
                    writeRecord: { [weak self] data in
                        guard let self else { throw CancellationError() }
                        try await self.sendRaw(data)
                    }
                )
            case .deviceTLS:
                link = try await AsyncCoreTls.connect(
                    core: CoreDevice.shared,
                    readRecord: { [weak self] in
                        guard let self else { throw CancellationError() }
                        return try await self.receiveRecord()
                    },
                    writeRecord: { [weak self] data in
                        guard let self else { throw CancellationError() }
                        try await self.sendRaw(data)
                    }
                )
            @unknown default:
                throw ClientError.insecureHost
            }
        } catch let error as ClientError {
            // A plaintext OYN1 listener reads the ClientHello as a bad header
            // and closes; that is the removed transport, not a transient
            // network error. Trust failures stay authentication errors.
            if case .message(let text) = error,
               text == "The host closed the stream." || text == "The host returned an empty read." {
                throw ClientError.insecureHost
            }
            throw error
        } catch {
            if ViewerSecurity.failedForMissingTLS(error) {
                DebugLog.write("transport TLS failed: no TLS record")
                throw ClientError.insecureHost
            }
            DebugLog.write("transport TLS failed: \(error)")
            throw ClientError.authentication
        }
        DebugLog.write("transport ready")
    }

    /// Runs the pairing comparison after the host opens an offer.
    func pair(prompt: @escaping @Sendable (CoreConfirmation) async -> CorePairingChoice) async throws {
        try await waitReady()
        do {
            _ = try await AsyncCoreTls.pair(
                core: CoreDevice.shared,
                readRecord: { [weak self] in
                    guard let self else { throw CancellationError() }
                    return try await self.receiveRecord()
                },
                writeRecord: { [weak self] data in
                    guard let self else { throw CancellationError() }
                    try await self.sendRaw(data)
                },
                prompt: prompt
            )
        } catch {
            throw ClientError.authentication
        }
    }

    /// Runs scan-to-pair after scanning the host's QR code (Phase 2 N8).
    func pairScan(qrUrl: String) async throws {
        try await waitReady()
        do {
            _ = try await AsyncCoreTls.pairScan(
                qrUrl: qrUrl,
                core: CoreDevice.shared,
                readRecord: { [weak self] in
                    guard let self else { throw CancellationError() }
                    return try await self.receiveRecord()
                },
                writeRecord: { [weak self] data in
                    guard let self else { throw CancellationError() }
                    try await self.sendRaw(data)
                }
            )
        } catch {
            throw ClientError.authentication
        }
    }

    private func waitReady() async throws {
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
                continuation.finish(throwing: error)
            case .waiting: break // Allow a transient path change until the timeout.
            case .cancelled: continuation.finish(throwing: CancellationError())
            default: break
            }
        }
        connection.start(queue: DispatchQueue(label: "oyna.abugeek.ios.tcp"))
        for try await _ in states {
            return
        }
        if timedOut { throw ClientError.timeout }
        throw CancellationError()
    }

    func receive(minimum: Int = 1, maximum: Int = 256 * 1024) async throws -> Data {
        if let link {
            return try await link.read(max: maximum)
        }
        return try await receiveRecord()
    }

    private func receiveRecord() async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            connection.receive(minimumIncompleteLength: 1, maximumLength: 256 * 1024) { data, _, complete, error in
                if let error { continuation.resume(throwing: error) }
                else if let data, !data.isEmpty { continuation.resume(returning: data) }
                else if complete { continuation.resume(throwing: ClientError.message("The host closed the stream.")) }
                else { continuation.resume(throwing: ClientError.message("The host returned an empty read.")) }
            }
        }
    }

    func send(_ packets: [OYN1Packet]) async throws {
        var data = Data()
        for packet in packets {
            data.append(OYN1Packet(kind: packet.kind, flags: packet.flags,
                                   sequence: sequence, payload: packet.payload).encoded)
            sequence &+= 1
        }
        if let link {
            try await link.send(data)
        } else {
            try await sendRaw(data)
        }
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

    /// The exporter keys for a trusted-device session.
    func sessionSecrets() -> SessionSecrets? {
        try? link?.sessionKeys()
    }

    /// The token for an upgraded long-code session, if this is one.
    func legacyToken() -> Data? {
        link?.legacyToken
    }

    /// The host's identity key for a trusted-device session.
    func peerKey() -> Data? {
        try? link?.session.peerPublicKey()
    }
}
