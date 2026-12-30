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
    private static let pinnedLogin = PinnedLoginHint()
    private let settings: ConnectionSettings
    private let streaming: Bool
    private var connection: NWConnection
    private var sequence: UInt32 = 0
    private var timedOut = false
    private let paired: Bool
    private let legacyCode: String?
    /// Asks a person at a host outside the trusted group for a one-time visit.
    private let oneOff: Bool
    private var link: AsyncCoreTls?
    private var pinnedLegacyToken: Data?
    private var prefetchedRaw = Data()

    init(settings: ConnectionSettings, legacyCode: String? = nil, oneOff: Bool = false,
         streaming: Bool = false) throws {
        guard settings.isValid, NWEndpoint.Port(rawValue: UInt16(settings.port)) != nil else {
            throw ClientError.message("Enter a host and a port from 1 to 65535.")
        }
        self.settings = settings
        self.streaming = streaming
        self.paired = settings.paired
        self.legacyCode = legacyCode
        self.oneOff = oneOff
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        self.connection = Self.makeConnection(settings: settings, parameters: NWParameters(tls: nil, tcp: tcp),
                                              streaming: streaming)
    }

    private static func makeConnection(settings: ConnectionSettings, parameters: NWParameters,
                                       streaming: Bool) -> NWConnection {
        if streaming { parameters.serviceClass = .interactiveVideo }
        let port = NWEndpoint.Port(rawValue: UInt16(settings.port))!
        if let name = settings.serviceName {
            return NWConnection(
                to: .service(name: name, type: "_oyna._tcp", domain: settings.serviceDomain ?? "local.", interface: nil),
                using: parameters
            )
        }
        return NWConnection(
            host: NWEndpoint.Host(settings.host.trimmingCharacters(in: .whitespacesAndNewlines)),
            port: port,
            using: parameters
        )
    }

    /// `reconnecting`: this host already streamed to us over TLS in this session.
    /// A line that drops during its handshake is then a host going away, not an
    /// old host or a refused identity, so the caller may try again. Every try
    /// still uses the same authenticated transport.
    func open(reconnecting: Bool = false) async throws {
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
        // A previous OPA1 success lets us skip a rejected OPA2 probe and
        // its extra TCP/TLS handshake. Still verify the pin and token anew.
        let directPin: Data?
        if transport == .pinnedTLS, let legacyCode,
           let credential = PairingCode.key(from: legacyCode), credential.count == 64,
           await Self.pinnedLogin.matches(connection.endpoint, fingerprint: Array(credential.prefix(32))) {
            directPin = credential
        } else {
            directPin = nil
            try await waitReady()
        }
        do {
            switch transport {
            case .pinnedTLS:
                if let directPin {
                    try await openPinnedLegacyOPA1(credential: directPin)
                    break
                }
                guard let legacyCode, !legacyCode.isEmpty else {
                    throw ClientError.insecureHost
                }
                do {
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
                } catch let upgradeError {
                    guard let credential = PairingCode.key(from: legacyCode), credential.count == 64 else {
                        throw upgradeError
                    }
                    DebugLog.write("long-code upgrade unavailable (\(upgradeError)); trying OPA1 pinned TLS")
                    try await openPinnedLegacyOPA1(credential: credential)
                    await Self.pinnedLogin.record(connection.endpoint, fingerprint: Array(credential.prefix(32)))
                }
            case .deviceTLS:
                let start = oneOff ? AsyncCoreTls.connectOnce : AsyncCoreTls.connect
                link = try await start(
                    CoreDevice.shared,
                    { [weak self] in
                        guard let self else { throw CancellationError() }
                        return try await self.receiveRecord()
                    },
                    { [weak self] data in
                        guard let self else { throw CancellationError() }
                        try await self.sendRaw(data)
                    }
                )
            @unknown default:
                throw ClientError.insecureHost
            }
        } catch let error as NWError where reconnecting {
            DebugLog.write("transport lost during handshake: \(error)")
            throw error
        } catch let error as ClientError {
            // A plaintext OYN1 listener reads the ClientHello as a bad header
            // and closes; that is the removed transport, not a transient
            // network error. Trust failures stay authentication errors.
            if !reconnecting, case .message(let text) = error,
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

    private func openPinnedLegacyOPA1(credential: Data) async throws {
        connection.cancel()
        connection = Self.makeConnection(settings: settings, parameters: TLSParameters.paired(key: credential),
                                         streaming: streaming)
        timedOut = false
        try await waitReady()
        let token = Data(credential.suffix(32))
        var auth = Data("OPA1".utf8)
        auth.append(token)
        try await sendRaw(auth)
        var reply = Data()
        while reply.count < 5 {
            reply.append(try await receiveRecord())
        }
        guard reply.prefix(4) == Data("OPA1".utf8), reply[4] == 1 else {
            throw ClientError.authentication
        }
        if reply.count > 5 {
            prefetchedRaw = Data(reply.dropFirst(5))
        }
        pinnedLegacyToken = token
        DebugLog.write("OPA1 pairing authenticated")
    }

    struct PairingOutcome: Sendable {
        let resolvedTier: PairingChoice?
        let downgradedFromMine: Bool
        let peerKey: Data?
        /// The name the host gave while pairing, if it sent one.
        var peerName: String? = nil
    }

    /// Runs the pairing comparison after the host opens an offer.
    func pair(prompt: @escaping @Sendable (CoreConfirmation) async -> CorePairingChoice) async throws -> PairingOutcome {
        try await waitReady()
        do {
            let tls = try await AsyncCoreTls.pair(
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
            return PairingOutcome(
                resolvedTier: tls.resolvedPairingTier,
                downgradedFromMine: tls.pairingDowngradedFromMine,
                peerKey: tls.session.peerPublicKey(),
                peerName: tls.pairedPeerName
            )
        } catch {
            throw ClientError.authentication
        }
    }

    /// Runs scan-to-pair after scanning the host's QR code (Phase 2 N8).
    func pairScan(qrUrl: String) async throws -> PairingOutcome {
        try await waitReady()
        // The host's person has to tap Add, so wait as long as the host does
        // (PAIRING_TIMEOUT in crates/device). Closing the connection is what
        // ends a pending read, for the deadline and for Cancel alike.
        let deadline = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(150)); await self?.expire() }
            catch { return }
        }
        defer { deadline.cancel() }
        do {
            let tls = try await withTaskCancellationHandler {
                try await AsyncCoreTls.pairScan(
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
            } onCancel: {
                Task { await self.close() }
            }
            return PairingOutcome(
                resolvedTier: tls.resolvedPairingTier,
                downgradedFromMine: tls.pairingDowngradedFromMine,
                peerKey: tls.session.peerPublicKey(),
                peerName: tls.pairedPeerName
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
        connection.start(queue: DispatchQueue(label: "oyna.abugeek.ios.tcp", qos: streaming ? .userInitiated : .default))
        for try await _ in states {
            return
        }
        if timedOut { throw ClientError.timeout }
        throw CancellationError()
    }

    func receive(minimum: Int = 1, maximum: Int = 256 * 1024) async throws -> Data {
        if !prefetchedRaw.isEmpty {
            let chunk = Data(prefetchedRaw.prefix(maximum))
            prefetchedRaw.removeFirst(chunk.count)
            return chunk
        }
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

    /// The token for an upgraded long-code or OPA1 session, if this is one.
    func legacyToken() -> Data? {
        link?.legacyToken ?? pinnedLegacyToken
    }

    /// The host's identity key for a trusted-device session.
    func peerKey() -> Data? {
        try? link?.session.peerPublicKey()
    }
}
